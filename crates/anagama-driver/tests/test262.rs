//! test262 SKELETON harness (Q1 row 3 decision record in STATUS.md).
//!
//! This is NOT the official test262 suite (not vendored: ~1GB checkout
//! decision deferred). It mimics test262 conventions — self-contained
//! cases with an expected printed value, run through Node (oracle),
//! T0, and Cranelift — over the subset our TC39-relevant surface covers
//! today: numeric ops, control flow, arrays, objects, strings, unions.
//! Official test262 adoption needs the D-tier (Q2); this skeleton proves
//! the harness shape and the three-way comparison plumbing.

use anagama_cg::Scalar;
use anagama_driver::{compile_clif, compile_source, compile_tir_source};
use std::process::Command;

struct Case {
    name: &'static str,
    ts: &'static str,
}

const CASES: &[Case] = &[
    Case {
        name: "math-intrinsics-typed",
        ts: "export function calc(): number { return Math.floor(3.7) + Math.abs(-5) + Math.min(2, 9) + Math.max(4, 1) + Math.sqrt(16); }\nconsole.log(calc());\n",
    },
    Case {
        name: "json-parse-typed",
        ts: "export type Rec = {a: number, b: number};\nexport function calc(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":20,\\\"b\\\":22}\") as Rec; return o.a + o.b; }\nconsole.log(calc());\n",
    },
    Case {
        name: "arith-precedence",
        ts: "export function calc(): number { return 2 + 3 * 4 - 10 / 5; }\nconsole.log(calc());\n",
    },
    Case {
        name: "modulo-neg",
        ts: "export function calc(): number { return -7 % 3; }\nconsole.log(calc());\n",
    },
    Case {
        name: "bitwise",
        ts: "export function calc(): number { return (12 & 10) | (1 << 3); }\nconsole.log(calc());\n",
    },
    Case {
        name: "loop-sum",
        ts: "export function calc(): number { let s: number = 0; for (let i: number = 0; i < 100; i++) { s = s + i; } return s; }\nconsole.log(calc());\n",
    },
    Case {
        name: "while-countdown",
        ts: "export function calc(): number { let n: number = 10; let s: number = 0; while (n > 0) { s = s + n; n = n - 1; } return s; }\nconsole.log(calc());\n",
    },
    Case {
        name: "array-index-sum",
        ts: "export function calc(): number { const a: number[] = [5, -2, 9, 4]; let s: number = 0; for (let i: number = 0; i < a.length; i++) { s = s + a[i]; } return s; }\nconsole.log(calc());\n",
    },
    Case {
        name: "object-fields",
        ts: "export type P = {x: number, y: number};\nexport function calc(): number { const p: P = {x: 6, y: 7}; return p.x * p.y; }\nconsole.log(calc());\n",
    },
    Case {
        name: "string-concat",
        ts: "export function calc(): string { let s: string = \"a\"; for (let i: number = 0; i < 3; i++) { s = s + \"b\"; } return s; }\nconsole.log(calc());\n",
    },
    Case {
        name: "union-tag",
        ts: "export type U = {kind: string, v: number} | {kind: string, w: number};\nexport function calc(): number { const u: U = {kind: \"b\", w: 41}; if (u.kind === \"a\") { return u.v; } return u.w + 1; }\nconsole.log(calc());\n",
    },
    Case {
        name: "recursion-fib",
        ts: "export function f(n: number): number { if (n < 2) { return n; } return f(n - 1) + f(n - 2); }\nexport function calc(): number { return f(18); }\nconsole.log(calc());\n",
    },
    Case {
        name: "nested-if",
        ts: "export function calc(): number { let a: number = 3; if (a > 1) { if (a > 2) { a = a * 10; } else { a = a + 1; } } else { a = 0; } return a; }\nconsole.log(calc());\n",
    },
    Case {
        name: "string-eq",
        ts: "export function calc(): number { const s: string = \"route\"; if (s === \"route\") { return 1; } return 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "float-div",
        ts: "export function calc(): number { return 7 / 2; }\nconsole.log(calc());\n",
    },
    Case {
        name: "array-assign",
        ts: "export function calc(): number { const a: number[] = [1, 2, 3]; a[1] = 20; return a[0] + a[1] + a[2]; }\nconsole.log(calc());\n",
    },
    Case {
        name: "field-mutate",
        ts: "export type C = {n: number};\nexport function calc(): number { const c: C = {n: 5}; c.n = c.n + 37; return c.n; }\nconsole.log(calc());\n",
    },
    Case {
        name: "ternary",
        ts: "export function calc(): number { const x: number = 5; return x > 3 ? x * 2 : x; }\nconsole.log(calc());\n",
    },
    Case {
        name: "logical-and",
        ts: "export function calc(): number { const a: boolean = true; const b: boolean = false; if (a && !b) { return 9; } return 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "object-in-array",
        ts: "export type P = {x: number, y: number};\nexport function calc(): number { const a: P[] = [{x: 1, y: 20}, {x: 3, y: 4}]; return a[0].y + a[1].x; }\nconsole.log(calc());\n",
    },
    Case {
        name: "string-concat-len",
        ts: "export function calc(): number { const s: string = \"ab\" + \"cd\"; return s.length; }\nconsole.log(calc());\n",
    },
    Case {
        name: "string-length",
        ts: "export function calc(): number { const s: string = \"route\"; return s.length; }\nconsole.log(calc());\n",
    },
    Case {
        name: "utf16-string-length",
        ts: "export function calc(): number { const a: number = \"é\".length; const b: number = \"🙂\".length; const c: number = \"a🙂b\".length; let n: number = 0; for (const ch of \"a🙂b\") { n = n + 1; } return a * 1000 + b * 100 + c * 10 + n; }\nconsole.log(calc());\n",
    },
    Case {
        name: "param-array-of-objects",
        ts: "export type P = {x: number, y: number};\nexport function firstY(a: P[]): number { return a[0].y; }\nexport function calc(): number { const a: P[] = [{x: 1, y: 42}]; return firstY(a); }\nconsole.log(calc());\n",
    },
    Case {
        name: "returned-array-of-objects",
        ts: "export type P = {x: number, y: number};\nexport function make(): P[] { return [{x: 1, y: 42}]; }\nexport function calc(): number { const a: P[] = make(); return a[0].y; }\nconsole.log(calc());\n",
    },
    Case {
        name: "field-array-of-objects",
        ts: "export type P = {x: number, y: number};\nexport type W = {items: P[]};\nexport function calc(): number { const w: W = {items: [{x: 1, y: 42}]}; return w.items[0].y; }\nconsole.log(calc());\n",
    },
    Case {
        name: "nested-array-sum",
        ts: "export function calc(): number { const a: number[][] = [[1, 2], [3, 4]]; let s: number = 0; for (let i: number = 0; i < a.length; i++) { for (let j: number = 0; j < a[i].length; j++) { s = s + a[i][j]; } } return s; }\nconsole.log(calc());\n",
    },
    Case {
        name: "nested-param-array-of-objects",
        ts: "export type P = {x: number, y: number};\nexport function second(a: P[][]): number { return a[0][1].y; }\nexport function calc(): number { const a: P[][] = [[{x: 1, y: 2}, {x: 3, y: 42}]]; return second(a); }\nconsole.log(calc());\n",
    },
    Case {
        name: "post-inc",
        ts: "export function calc(): number { let i: number = 0; i++; i++; i++; return i; }\nconsole.log(calc());\n",
    },
    Case {
        name: "object-is-typed",
        ts: "export function calc(): number { let r: number = 0; if (Object.is(0 / 0, 0 / 0)) { r = r + 1; } if (Object.is(0, -0)) { r = r + 10; } if (Object.is(0, 0)) { r = r + 100; } return r; }\nconsole.log(calc());\n",
    },
    Case {
        name: "union-null-eq-typed",
        ts: "export type U = {x: number} | null;\nexport function calc(): number { const o: U = null; const p: U = {x: 1}; return (o === null ? 1 : 0) + (p === null ? 10 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "sealed-and-bool-typed",
        ts: "export function calc(): number { const x: boolean = 5 > 3 && 2 > 1; return x ? 1 : 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "logical-typed",
        ts: "export function calc(): number { const a: number = 1; const b: number = 2; return (a || b) + (0 || b) + (a && b) + (0 && b); }\nconsole.log(calc());\n",
    },
    Case {
        name: "string-union-eq-typed",
        ts: "export type U = string | string;\nexport function calc(): number { const s: U = \"x\"; return s === \"x\" ? 1 : 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "union-eq-typed",
        ts: "export type U = {x: number} | {y: number};\nexport function calc(): number { const a: U = {x: 1}; const b: U = a; const c: U = {x: 1}; return (a === b ? 1 : 0) + (a === c ? 10 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "typeof-degen-union-typed",
        ts: "export type U = number | number;\nexport function calc(): number { const x: U = 3; return typeof x === \"number\" ? 1 : 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "typeof-union-obj-typed",
        ts: "export type U = {x: number} | null;\nexport function calc(): number { const o: U = null; return typeof o === \"object\" ? 1 : 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "union-void-eq-typed",
        ts: "export type U = number | undefined;\nexport type S = string | undefined;\nexport function calc(): number {\n let u: U = 97;\n let r: number = 0;\n if (u === 97) { r = r + 1; }\n if (u !== 98) { r = r + 10; }\n if (u < 98) { r = r + 100; }\n let d: U = undefined;\n if (d === 97) { r = r + 1000; }\n if (typeof d === \"undefined\") { r = r + 10000; }\n let s: S = \"x\";\n if (s === \"x\") { r = r + 100000; }\n if (s === 97) { r = r + 1000000; }\n if (typeof s === \"string\") { r = r + 10000000; }\n return r;\n}\nconsole.log(calc());\n",
    },
    Case {
        name: "typeof-any-dynamic-typed",
        ts: "export function kind(x: any): number { if (typeof x === \"number\") { return 1; } if (typeof x === \"string\") { return 2; } if (typeof x === \"boolean\") { return 4; } if (typeof x === \"object\") { return 8; } if (typeof x === \"undefined\") { return 16; } return 0; }\nexport function calc(): number { let r: number = 0; r = r + kind(1); r = r + kind(\"a\") * 100; r = r + kind(true) * 10000; r = r + kind(null) * 1000000; r = r + kind(undefined) * 100000000; return r; }\nconsole.log(calc());\n",
    },
    Case {
        name: "mixed-scalar-union-typed",
        ts: "export type U = number | string;\nexport function eq(x: U, y: U): number { return x === y ? 1 : 0; }\nexport function same(x: U, y: U): number { return Object.is(x, y) ? 1 : 0; }\nexport function calc(): number { let a: U = 5; let b: U = \"x\"; let n: number | null = null; let r: number = 0; r = r + eq(a, 5) + eq(a, \"x\") * 10 + eq(b, \"x\") * 100 + eq(b, 5) * 1000; r = r + same(a, 5) * 10000 + same(b, \"x\") * 100000 + same(n, null) * 1000000; return r; }\nconsole.log(calc());\n",
    },
    Case {
        name: "any-array-index-typed",
        ts: "export function first(x: any): number { return x[0]; }\nexport function calc(): number { let a: any = [3, 4, 5]; return first(a) * 10 + first([7, 8]); }\nconsole.log(calc());\n",
    },
    Case {
        name: "null-typed",
        ts: "export function calc(): number { const x = null; return x === null ? 1 : 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "typeof-typed",
        ts: "export function calc(): number { let x: number = 5; return typeof x === \"number\" ? 1 : 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "obj-length-field-typed",
        ts: "export function calc(): number { const o = {length: 42}; return o.length; }\nconsole.log(calc());\n",
    },
    Case {
        name: "ushr-negative-typed",
        ts: "export function calc(): number { return -1 >>> 33; }\nconsole.log(calc());\n",
    },
    Case {
        name: "shift-overflow-typed",
        ts: "export function calc(): number { return 1 << 31; }\nconsole.log(calc());\n",
    },
    Case {
        name: "shift-mask-typed",
        ts: "export function calc(): number { let x: number = 1; x <<= 33; return x; }\nconsole.log(calc());\n",
    },
    Case {
        name: "pow-typed",
        ts: "export function calc(): number { let x: number = 2; x **= 3; return x + 2 ** 3; }\nconsole.log(calc());\n",
    },
    Case {
        name: "array-identity-typed",
        ts: "export function calc(): number { const a: number[] = [1]; const b: number[] = a; const c: number[] = [1]; return (a === b ? 10 : 0) + (a === c ? 1 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "object-identity-typed",
        ts: "export type P = {x: number};\nexport function calc(): number { const o: P = {x: 1}; const p: P = o; const q: P = {x: 1}; return (o === p ? 10 : 0) + (o === q ? 1 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "shadow-assign-typed",
        ts: "export function calc(): number { let x: number = 1; { x = 5; } { let x: number = 2; x = 9; } return x; }\nconsole.log(calc());\n",
    },
    Case {
        name: "block-shadow-typed",
        ts: "export function calc(): number { let x: number = 1; { let x: number = 2; } return x; }\nconsole.log(calc());\n",
    },
    Case {
        name: "switch-typed",
        ts: "export function calc(): number { let r: number = 0; switch (2) { case 1: r = 10; break; case 2: r = 20; break; default: r = 30; break; } switch (9) { case 1: r = 1; break; default: r = 99; break; } return r; }\nconsole.log(calc());\n",
    },
    Case {
        name: "array-isarray-typed",
        ts: "export function calc(): number { const a: number[] = [1, 2]; const s: string = \"x\"; return (Array.isArray(a) ? 1 : 0) + (Array.isArray(s) ? 2 : 0) + (Array.isArray(a[0]) ? 4 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "object-keys-typed",
        ts: "export type P = {a: number, b: number};\nexport function calc(): number { const o: P = {a: 20, b: 22}; const ks = Object.keys(o); const vs = Object.values(o); const tag = ks[1] === \"b\" ? 1 : 0; return ks.length * 1000 + vs[0] + vs[1] + tag; }\nconsole.log(calc());\n",
    },
    Case {
        name: "array-search-typed",
        ts: "export function calc(): number { const a: number[] = [10, 20, 30]; const s: string[] = [\"x\", \"y\"]; return a.indexOf(20) * 1000 + a.indexOf(99) + a.indexOf(10, -99) + (a.includes(30) ? 100 : 0) + (s.includes(\"y\") ? 10 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "array-join-typed",
        ts: "export function calc(): number { const a: number[][] = [[1, 2], [3]]; return a.join(\"-\") === \"1,2-3\" ? 1 : 0; }\nconsole.log(calc());\n",
    },
    Case {
        name: "not-num-typed",
        ts: "export function calc(): number { const a = !0 ? 1 : 0; const b = !3 ? 1 : 0; const c = 0 || 5; const d = 3 || 5; const e = 0 && 9; const f = 2 && 9; return a * 100000 + b * 10000 + c * 1000 + d * 100 + e * 10 + f; }\nconsole.log(calc());\n",
    },
    Case {
        name: "split-elems-typed",
        ts: "export function calc(): number { const p = \"a,b,c\".split(\",\"); const t = p[0] === \"a\" && p[1] === \"b\" && p.length === 3 ? 1 : 0; return t * 10 + p.join(\"-\").length; }\nconsole.log(calc());\n",
    },
    // Batch PAH3 (sealed sweep D1): direct if/while/for conditions
    // on Num (NaN) / Str ("") materialize like ternary conds
    // (raw F64/Ptr fed CondBranch: clif verifier dump, RefVm/patch
    // always-true + infinite loops).
    Case {
        name: "cond-numstr-typed",
        ts: "export function calc(): number { let nn: number = 0/0; let s: string = \"\"; let r: number = 0; if (nn) { r = r + 1; } if (s) { r = r + 10; } let x: number = 0; while (nn) { x = x + 1; if (x > 5) { break; } } r = r + x * 100; x = 0; while (s) { x = x + 1; if (x > 5) { break; } } r = r + x * 1000; for (let i: number = 0; nn; i++) { x = x + 1; if (i > 5) { break; } } r = r + x * 10000; return r; }\nconsole.log(calc());\n",
    },
    // Batch PAH3 (sealed sweep D2): type-directed unary `!` on
    // Str/Obj/Arr (was Bool-forced+: clif bxor / RefVm zero-test
    // on pointers; also poisoned the `||` desugar).
    Case {
        name: "not-typed2",
        ts: "export function calc(): number { const a = !\"\" ? 1 : 0; const b = !\"x\" ? 1 : 0; const arr: number[] = [1]; const c = !arr ? 1 : 0; const o = {a: 1}; const d = !o ? 1 : 0; const e = (\"\" || \"fb\").length; const f = (\"x\" || \"fb\").length; return a * 1000000 + b * 100000 + c * 10000 + d * 1000 + e * 10 + f; }\nconsole.log(calc());\n",
    },
    // Batch PAH3 (sealed sweep D3): patch-tier USHR_I stencil
    // encoding (LSRV option bits; was RORV-class garbage).
    Case {
        name: "ushr-typed",
        ts: "export function calc(): number { const a = (8 >>> 2) === 2 ? 1 : 0; const b = (-1 >>> 0) === 4294967295 ? 1 : 0; const c = (-1 >>> 33) === 2147483647 ? 1 : 0; const d = (5 >>> 0) === 5 ? 1 : 0; return a * 1000 + b * 100 + c * 10 + d; }\nconsole.log(calc());\n",
    },
    // Batch PAH3 (sealed sweep D11): Math.pow(1, NaN) is NaN in JS
    // (IEEE pow returns 1).
    Case {
        name: "pow-nan-typed",
        ts: "export function calc(): number { const a = Math.pow(1, 0/0); const b = 1 ** (0/0); const c = Math.pow(0, 0/0); const d = Math.pow(0/0, 0); return (a !== a ? 1 : 0) * 1000 + (b !== b ? 1 : 0) * 100 + (c !== c ? 1 : 0) * 10 + (d === 1 ? 1 : 0); }\nconsole.log(calc());\n",
    },
    // Batch PAH3 (sealed sweep D10): lastIndexOf with NaN position
    // searches from the end (indexOf with NaN searches from 0).
    Case {
        name: "lastindexof-nan-typed",
        ts: "export function calc(): number { const a = \"hello world hello\".lastIndexOf(\"hello\", 0/0); const b = \"hello\".indexOf(\"l\", 0/0); const c = \"hello\".lastIndexOf(\"l\", 0/0); return a * 100 + b * 10 + c; }\nconsole.log(calc());\n",
    },
    // Batch PAH3 (sealed sweep D5): join of nested arrays whose first
    // inner array is empty (chain seeding from the TIR element type).
    Case {
        name: "join-empty-nested-typed",
        ts: "export function calc(): number { const a = [[], []].join(\"-\"); const b = [[], [1], []].join(\"-\"); return (a === \"-\" ? 1 : 0) * 10 + (b === \"-1-\" ? 1 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "member-incdec-typed",
        ts: "export function calc(): number { const a: number[] = [10, 20, 30]; const old = a[1]++; const nw = ++a[1]; a[2]--; --a[0]; const o: {x: number} = {x: 5}; const ox = o.x++; return old + nw + a[0] + a[1] + a[2] + ox + o.x; }\nconsole.log(calc());\n",
    },
    // Batch PAH49: UTF-16 code-unit length, split on an astral
    // separator and indexOf of an astral substring. Indexing INSIDE
    // a surrogate pair is not pinned: T0/Clif/D0 disagree on
    // lone-surrogate reads. indexOf of ASCII AFTER an astral prefix
    // is also left out: T0 returns a byte offset there.
    Case {
        name: "utf16-split-typed",
        ts: "export function calc(): number { const s: string = \"a🙂b🙂c\"; const parts = s.split(\"🙂\"); return s.length * 1000 + s.indexOf(\"🙂\") * 10 + parts.length; }\nconsole.log(calc());\n",
    },
    Case {
        name: "utf16-split-count-typed",
        ts: "export function calc(): number { const s: string = \"a🙂b🙂c\"; const p = s.split(\"🙂\"); return s.length * 100 + p.length; }\nconsole.log(calc());\n",
    },
    // Lone-surrogate halves: charCodeAt/codePointAt stay exact on both
    // UTF-16 units of a stored scalar. The value type keeps whole
    // scalars only, so a lone half is never materialized; T0/Clif/D0
    // must agree on the numeric reads (string-returning reads inside a
    // pair are pinned by the per-tier unit tests instead).
    // Lone halves survive literal decoding, indexing, slicing and
    // fromCharCode across the sealed tiers (Node-verified).
    Case {
        name: "utf16-lone-surrogate-preserve-typed",
        ts: "export function calc(): number { const s = \"\\ud83d\\ude00x\\ud800\"; const a = s.length === 4 ? 1 : 0; const b = s.charCodeAt(3) === 55296 ? 1 : 0; const c = s.at(3) === \"\\ud800\" ? 1 : 0; const d = s.charCodeAt(0) === 55357 ? 1 : 0; return a * 1000 + b * 100 + c * 10 + d; }\nconsole.log(calc());\n",
    },
    Case {
        name: "utf16-real-pua-and-surrogates-typed",
        ts: "export function calc(): number { const p = \"\\uE000\\uE001\\uE7FF\"; const m = \"A\\uE000\\uD83D\\uDE00\\uD800\\uE7FF\"; let n = 0; for (const ch of m) { n = n + 1; } const a = p.length === 3 ? 1 : 0; const b = p.charCodeAt(1) === 57345 ? 1 : 0; const c = m.length === 6 ? 1 : 0; const d = m.charCodeAt(4) === 55296 ? 1 : 0; const e = m.charCodeAt(5) === 59391 ? 1 : 0; const f = p.slice(1, 3).charCodeAt(0) === 57345 ? 1 : 0; const g = n === 5 ? 1 : 0; return a * 1000000 + b * 100000 + c * 10000 + d * 1000 + e * 100 + f * 10 + g; }\nconsole.log(calc());\n",
    },
    Case {
        name: "utf16-lone-surrogate-numeric-typed",
        ts: "export function calc(): number { const s: string = \"\\u{1F600}\"; const a = s.charCodeAt(0) === 55357 ? 1 : 0; const b = s.charCodeAt(1) === 56832 ? 1 : 0; const c = s.codePointAt(0) === 128512 ? 1 : 0; const d = s.codePointAt(1) === 56832 ? 1 : 0; return a * 1000 + b * 100 + c * 10 + d; }\nconsole.log(calc());\n",
    },
    // Batch PAH52: features landed in PAH49-51 are D0-only at this
    // HEAD (sealed lowering rejects BigInt literals, `new`,
    // `instanceof`, Symbol calls, tagged templates, RegExp split,
    // try/finally, `.sort`, Buffer and integrity statics), so their
    // coverage lives in D0_CASES below. The for-of cases here run on
    // the sealed index-loop desugar, not the iterator protocol.
    Case {
        name: "forof-string-break-typed",
        ts: "export function calc(): number { let n: number = 0; for (const c of \"abcd\") { if (n === 2) { break; } n = n + 1; } return n; }\nconsole.log(calc());\n",
    },
    Case {
        name: "forof-string-skip-typed",
        ts: "export function calc(): number { let n: number = 0; for (const c of \"abca\") { if (c === \"a\") { continue; } n = n + 1; } return n; }\nconsole.log(calc());\n",
    },
    // Sealed-tier breadth: string repeat/pad/at, numeric parsing and
    // array concat all lower in the sealed subset.
    Case {
        name: "string-repeat-pad-at-typed",
        ts: "export function calc(): number { const s: string = \"ab\".repeat(3); const p: string = \"5\".padStart(3, \"0\"); const q: string = \"5\".padEnd(3, \"0\"); const r: string = \"abc\".padStart(6, \"ab\"); const t: string = \"route\".at(-2); return (s === \"ababab\" ? 1 : 0) * 10000 + (p === \"005\" ? 1 : 0) * 1000 + (q === \"500\" ? 1 : 0) * 100 + (r === \"abaabc\" ? 1 : 0) * 10 + (t === \"t\" ? 1 : 0); }\nconsole.log(calc());\n",
    },
    Case {
        name: "parseint-float-typed",
        ts: "export function calc(): number { const a: number = parseInt(\"42px\"); const b: number = Number.parseInt(\"0x1f\"); const c: number = parseFloat(\"3.14x\") === 3.14 ? 1 : 0; const d: number = Number(\"  12  \"); const e: number = parseInt(\"10\", 2); return a * 10000 + b * 100 + c * 10 + d + e; }\nconsole.log(calc());\n",
    },
    Case {
        name: "string-slice-at-typed",
        ts: "export function calc(): number { const s: string = \"route\"; const a: string = s.slice(1, 3); const b: string = s.slice(-2); const c: string = s.at(0); return (a === \"ou\" ? 100 : 0) + (b === \"te\" ? 10 : 0) + (c === \"r\" ? 1 : 0); }\nconsole.log(calc());\n",
    },
    // PAH61: the codePointAt OOB tag crosses direct Num call arguments
    // and bare F64 Any/Union slots on the sealed tiers.
    Case {
        name: "codepointat-oob-args-slots-typed",
        ts: "export function show(x: number): number { let r: number = 0; if (x === undefined) { r = r + 1; } if (Object.is(x, undefined)) { r = r + 2; } if (typeof x === \"undefined\") { r = r + 4; } if (String(x) === \"undefined\") { r = r + 8; } if (!x) { r = r + 16; } return r; }\nexport function calc(): number { const a: any = \"a\".codePointAt(9); const u: number | undefined = \"a\".codePointAt(0); const o: { x: any } = { x: \"a\".codePointAt(9) }; let r: number = show(\"a\".codePointAt(9)) * 100 + show(\"a\".codePointAt(0)); if (a === undefined) { r = r + 10000; } if (o.x === undefined) { r = r + 20000; } if (String(u) === \"97\") { r = r + 40000; } return r; }\nconsole.log(calc());\n",
    },
];

fn tsgo_bin() -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)?
        .to_path_buf();
    let p = root.join("tools/tsgo-dist/lib/tsc");
    if p.exists() { Some(p) } else { None }
}

fn node_bin() -> Option<String> {
    let out = Command::new("sh")
        .args(["-c", "command -v node"])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

#[test]
fn sealed_union_null_err() {
    // PAH62: number|null unions now carry a NaN-box tag, so the null
    // discrimination compiles on the sealed tier.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export type U = number | null;\nexport function f(x: U): number { return x === null ? 1 : 0; }\nconsole.log(f(null));\n",
    );
    assert!(r.is_ok(), "sealed union-null comparison now compiles");
}

#[test]
fn sealed_scalar_union_eq_err() {
    // PAH62: mixed scalar unions use the tagged representation, so
    // equality compiles and discriminates at run time.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export type U = number | string;\nexport function f(x: U): number { return x === 1 ? 1 : 0; }\nconsole.log(f(1));\n",
    );
    assert!(r.is_ok(), "sealed scalar-union equality now compiles");
}

#[test]
fn sealed_mixed_union_typeof_err() {
    // PAH62: mixed unions decode the runtime tag for typeof.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export type U = number | {x: number};\nexport function f(v: U): number { return typeof v === \"number\" ? 1 : 0; }\nconsole.log(f(1));\n",
    );
    assert!(r.is_ok(), "sealed mixed-union typeof now compiles");
    let r = compile_source(
        "export type U = string | boolean;\nexport function f(v: U): number { return typeof v === \"string\" ? 1 : 0; }\nconsole.log(f(\"x\"));\n",
    );
    assert!(r.is_ok(), "sealed string|bool union typeof now compiles");
    let r = compile_source(
        "export function f(): number { return Object.is(1, 1) ? 1 : 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed Object.is compiles (Batch CW)");
}

#[test]
fn sealed_null_err_and_logical_stmt() {
    // Sealed null literal now compiles (TIR Null, Batch CR);
    // logical assignment expressions Err (stmt form desugars).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const x = null; return 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed null compiles");
    // Statement-level logical assignment desugars to If+Assign in
    // the converter, which the sealed tier handles.
    let r = compile_source(
        "export function f(): number { let x: number = 0; x ||= 5; return x; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed stmt logical assign compiles via desugar");
}

#[test]
fn sealed_mixed_ternary_err() {
    // Untagged ternary joins with differing branch types Err
    // explicitly instead of misprinting one branch (Batch EL).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const x = 0 && true; return 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "mixed-type && must Err");
    let r = compile_source(
        "export function f(): string { let s: string = \"ab\"; const t = true ? s : 1; return s; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "string/number ternary must Err");
}

#[test]
fn ledger_claims_well_formed() {
    // No tooling: a plain unit test over the committed LEDGER.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf();
    let text = std::fs::read_to_string(root.join("LEDGER.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let claims = v["claims"].as_array().unwrap();
    assert!(!claims.is_empty());
    for c in claims {
        for k in ["name", "value", "unit", "source"] {
            // `value` may be a JSON scalar (bool/number) for
            // measured claims; everything must be present.
            let present = match &c[k] {
                serde_json::Value::String(s) => !s.is_empty(),
                v => !v.is_null(),
            };
            assert!(present, "claim missing {k}: {c}");
        }
    }
    let mut names: Vec<&str> = claims.iter().map(|c| c["name"].as_str().unwrap()).collect();
    let n = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), n, "duplicate claim names");
}

#[test]
fn sealed_mixed_bool_obj_ternary_err() {
    // Obj vs Bool branches: no tagged union, explicit Err
    // (Batch EU; the D1 counterpart is a leader-merge Err).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(c: boolean): number { const x = c ? {a: 1} : true; return 0; }\nconsole.log(f(true));\n",
    );
    assert!(r.is_err(), "mixed Obj/Bool ternary must Err");
}

#[test]
fn sealed_operand_kind_errs() {
    // Non-numeric operands where the sealed subset has no
    // coercion: explicit Errs instead of verifier-invalid LIR
    // (Batch ES). Any stays allowed as the dynamic fallback.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { return Math.floor(\"3\"); }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "Math.floor(Str) must Err");
    let r =
        compile_source("export function f(): number { return 1 * \"2\"; }\nconsole.log(f());\n");
    assert!(r.is_err(), "mixed-type arithmetic must Err");
    let r = compile_source("export function f(): number { return 1 - true; }\nconsole.log(f());\n");
    assert!(r.is_err(), "bool arithmetic must Err");
}

#[test]
fn sealed_optional_ternary_nogo() {
    // `c ? o : null` joins Obj with Null: LIR typing cannot represent
    // the union (F64 vs Ptr/i64 slots) and a non-null static type would
    // hide the null at runtime (segfault probe). Explicit Err pinned;
    // needs tagged unions (docs/union-tagging.md). Batch EM.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export type P = {x: number};\nexport function f(c: boolean): number { const o: P = {x: 5}; const q = c ? o : null; return q === null ? 0 : 1; }\nconsole.log(f(true));\n",
    );
    assert!(r.is_err(), "optional-pattern ternary must Err until tagged");
}

#[test]
fn sealed_string_method_err() {
    // Batch PQ: sealed string transforms run (toUpperCase);
    // still-unsupported sealed string methods (split) Err
    // explicitly.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const s: string = \"ab\"; const t = s.toUpperCase(); return t === \"AB\" ? 1 : 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed toUpperCase must run");
    // Batch PO2: sealed split runs (string separator).
    let r = compile_source(
        "export function f(): number { const s: string = \"a,b\"; const t = s.split(\",\"); return t.length; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed split must run");
    // Regex-backed methods (match) still Err explicitly.
    let r = compile_source(
        "export function f(): number { const s: string = \"a1\"; const t = s.match(\"1\"); return t === null ? 0 : 1; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed match must Err explicitly");
}

#[test]
fn sealed_isarray_incdec_pins() {
    // Batch PU2: sealed Array.isArray folds on inferred types;
    // sealed member inc/dec is Num-only. Explicit Errs pinned.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const a: number[] = [1]; a[0]++; return Array.isArray(a) ? 1 : 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed isArray + a[i]++ must run");
    let r = compile_source(
        "export function f(x: any): boolean { return Array.isArray(x); }\nconsole.log(f([]));\n",
    );
    assert!(r.is_err(), "sealed isArray on any must Err explicitly");
    let r = compile_source(
        "export function f(): number { const a: string[] = [\"5\"]; a[0]++; return 1; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed Str-elem inc/dec must Err explicitly");
    let r = compile_source(
        "export function f(): number { const a: number[] = [1]; a.length++; return a.length; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed a.length++ must Err explicitly");
}

#[test]
fn sealed_object_keys_pins() {
    // Batch PW: sealed Object.keys/values/entries run on static
    // shapes; mixed-kind values, non-Str entries, any operands and
    // wrong arity Err explicitly.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export type P = {a: number, b: number};\nexport function f(): number { const o: P = {a: 1, b: 2}; return Object.keys(o).length + Object.values(o)[1]; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed Object.keys/values must run");
    let r = compile_source(
        "export type P = {a: number, b: string};\nexport function f(): number { const o: P = {a: 1, b: \"x\"}; return Object.values(o)[0]; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed values on mixed fields must Err");
    let r = compile_source(
        "export type P = {a: number};\nexport function f(): number { const o: P = {a: 1}; return Object.entries(o).length; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed entries on Num fields must Err");
    let r = compile_source(
        "export function f(x: any): number { return Object.keys(x).length; }\nconsole.log(f({}));\n",
    );
    assert!(r.is_err(), "sealed keys on any must Err");
    let r = compile_source(
        "export type P = {a: number};\nexport function f(): number { const o: P = {a: 1}; return Object.keys(o, o).length; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed keys arity must Err");
}

#[test]
fn sealed_array_search_pins() {
    // Batch PAA: sealed indexOf/includes/join run on typed arrays;
    // needle mismatch, non-string separator and arity Err.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const a: number[] = [1, 2]; return a.indexOf(2) + (a.includes(1) ? 10 : 0); }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed indexOf/includes must run");
    let r = compile_source(
        "export function f(): number { const a: number[] = [1, 2]; return a.indexOf(\"2\"); }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed needle mismatch must Err");
    let r = compile_source(
        "export function f(): number { const a: number[] = [1, 2]; return a.join(0) === \"1\" ? 1 : 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed join non-string sep must Err");
    let r = compile_source(
        "export function f(): number { const a: number[] = [1, 2]; return a.join(\"-\", 2) === \"1\" ? 1 : 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed join arity must Err");
}

#[test]
fn sealed_noncanonical_index_err() {
    // Batch PAH6 (sealed sweep D8): literal fractional/negative
    // indices Err instead of truncating to an element.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    for src in [
        "export function f(): number { const a: number[] = [1, 2]; return a[1.9]; }\nconsole.log(f());\n",
        "export function f(): number { const a: number[] = [1, 2]; a[1.9] = 5; return a[1]; }\nconsole.log(f());\n",
        "export function f(): number { const a: number[] = [1, 2]; a[-1]++; return a[0]; }\nconsole.log(f());\n",
    ] {
        let r = compile_source(src);
        let errs = r.as_ref().err().cloned().unwrap_or_default().join("; ");
        assert!(
            errs.contains("non-canonical array index"),
            "expected non-canonical Err, got {errs:?}"
        );
    }
    let r = compile_source(
        "export function f(): number { const a: number[] = [1, 2]; return a[1]; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "canonical index must run");
}

#[test]
fn sealed_dynamic_noncanonical_index() {
    // D8 dynamic guard: a computed non-canonical index never aliases an
    // element. T0 keeps JS property semantics (undefined); the LIR tiers
    // return the OOB sentinel (NaN). Node oracle: a[1.9] etc. -> undefined.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let src = "export function f(): number {\n\
        const a: number[] = [10, 20, 30];\n\
        const p: number = 1.9;\n\
        const q: number = 0.5;\n\
        const r: number = -0.5;\n\
        const s: number = 2.9;\n\
        const z: number = 0 / 0;\n\
        console.log(a[p]); console.log(a[q]); console.log(a[r]);\n\
        console.log(a[s]); console.log(a[z]);\n\
        return 0; }\nconsole.log(f());\n";
    let p = compile_source(src).unwrap();
    let (_, t0) = anagama_driver::run_t0(&p, "main", &[]).unwrap();
    assert_eq!(
        t0,
        vec![
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "undefined",
            "0"
        ],
        "T0 reads a non-canonical key as a named property"
    );
    let (_, lir) = anagama_driver::run_lir_ref(&p, "main", &[]).unwrap();
    assert_eq!(
        lir,
        vec!["NaN", "NaN", "NaN", "NaN", "NaN", "0"],
        "LIR returns the NaN OOB sentinel"
    );
    // Canonical dynamic indices still reach their element.
    let src = "export function f(): number { const a: number[] = [10, 20, 30]; const i: number = 1; a[i] = 99; return a[i]; }\nconsole.log(f());\n";
    let p = compile_source(src).unwrap();
    let (_, lir) = anagama_driver::run_lir_ref(&p, "main", &[]).unwrap();
    assert_eq!(lir, vec!["99"], "canonical dynamic index still aliases");
    // A non-canonical store is rejected by the unsigned bounds guard
    // (D6 policy: RefVm Err, CG abort) instead of writing element 1.
    let src = "export function f(): number { const a: number[] = [10, 20, 30]; const p: number = 1.9; a[p] = 99; return a[1]; }\nconsole.log(f());\n";
    let p = compile_source(src).unwrap();
    let err = anagama_driver::run_lir_ref(&p, "main", &[]).unwrap_err();
    assert!(
        err.contains("out of bounds"),
        "expected D6 OOB Err, got {err}"
    );
    // String property index uses the same guard; charAt keeps JS
    // ToIntegerOrInfinity (fractional truncation).
    let src = "export function f(): string { const s: string = \"hello\"; const p: number = 1.9; return s[p]; }\nconsole.log(f());\n";
    let p = compile_source(src).unwrap();
    let (_, lir) = anagama_driver::run_lir_ref(&p, "main", &[]).unwrap();
    assert_eq!(lir, vec![""], "s[1.9] yields the empty-string sentinel");
    let src = "export function f(): string { const s: string = \"hello\"; const p: number = 1.9; return s.charAt(p); }\nconsole.log(f());\n";
    let p = compile_source(src).unwrap();
    let (_, lir) = anagama_driver::run_lir_ref(&p, "main", &[]).unwrap();
    assert_eq!(lir, vec!["e"], "charAt(1.9) still truncates to 1");
}

#[test]
fn sealed_hetero_arraylit_err() {
    // Batch PAB4 (S3): heterogeneous literals Err explicitly
    // instead of elem-0 typing (garbage prints / join segfault).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const a = [1, \"x\"]; return a.length; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed hetero ArrayLit must Err");
    let r = compile_source(
        "export function f(): number { const a: number[] = [1, 2]; return a.length; }\nconsole.log(f());\n",
    );
    assert!(r.is_ok(), "sealed homogeneous ArrayLit must run");
}

#[test]
fn sealed_array_method_err() {
    // Array methods hit the same M1 member-call Err surface as
    // string methods (index assignment/length are separate ops).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const a: number[] = [1]; a.push(2); return a[0]; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "sealed array method must Err explicitly");
}

#[test]
fn sealed_arity_and_shape_errs() {
    // Arity checks (Math.*, Object.is), bare JSON.parse without
    // schema cast, and excess-property on typed literals are
    // explicit sealed Errs (anagama-lower surface, Batch DQ).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { return Math.floor(1.5, 2); }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "Math.floor wrong arity must Err");
    let r = compile_source(
        "export function f(): number { return Object.is(1) ? 1 : 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "Object.is wrong arity must Err");
    let r = compile_source(
        "export function f(): number { const o = JSON.parse(\"{\\\"a\\\":1}\"); return 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "bare JSON.parse must Err (add as T)");
    let r = compile_source(
        "export type P = {x: number};\nexport function f(): number { const o: P = {x: 1, y: 2}; return o.x; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "excess property must Err");
}

#[test]
fn sealed_host_call_errs() {
    // Host intrinsics enforce arity in anagama-lower; unknown
    // callees Err explicitly (never silently dropped).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const s = readTextFile(); return s.length; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "readTextFile wrong arity must Err");
    let r =
        compile_source("export function f(): number { return nosuchfn(1); }\nconsole.log(f());\n");
    assert!(r.is_err(), "call to unknown function must Err");
    let r = compile_source(
        "export function f(): number { const t: number = nowMs(1); return t; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "nowMs wrong arity must Err");
}

#[test]
fn sealed_assign_target_errs() {
    // Field assignment on non-objects, index assignment on
    // non-arrays: explicit sealed Errs (anagama-lower targets).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const x: number = 1; x.y = 2; return x; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "field assignment on number must Err");
    let r = compile_source(
        "export function f(): number { const x: number = 1; x[0] = 2; return x; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "index assignment on number must Err");
}

#[test]
fn sealed_loop_control_errs() {
    // break/continue outside loops: explicit sealed Errs.
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source("export function f(): number { break; return 0; }\nconsole.log(f());\n");
    assert!(r.is_err(), "break outside loop must Err");
    let r =
        compile_source("export function f(): number { continue; return 0; }\nconsole.log(f());\n");
    assert!(r.is_err(), "continue outside loop must Err");
}

#[test]
fn sealed_binop_and_json_errs() {
    // String+non-string, JSON.parse cast to a non-object type,
    // and decodeInto into a non-object destination are all
    // explicit sealed Errs (anagama-lower surface, Batch DS).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(): number { const s: string = \"a\" + 1; return s.length; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "string + number must Err in sealed tier");
    let r = compile_source(
        "export function f(): number { const x = JSON.parse(\"{\\\"a\\\":1}\") as number; return x; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "JSON.parse cast to non-object must Err");
    let r = compile_source(
        "export function f(): number { const x: number = 0; decodeInto(\"{\\\"a\\\":1}\", x); return x; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "decodeInto non-object destination must Err");
    let r = compile_source(
        "export type U = number | string;\nexport function f(x: U): number { return Object.is(x, 1) ? 1 : 0; }\nconsole.log(f(1));\n",
    );
    assert!(r.is_ok(), "Object.is on union operand now compiles (PAH62)");
    let r = compile_source(
        "export function g(): number { return 1; }\nexport function f(): number { g() = 2; return 0; }\nconsole.log(f());\n",
    );
    assert!(r.is_err(), "unsupported assignment target must Err");
}

#[test]
fn sealed_param_shape_errs() {
    // Rest parameters stay D0-only: the sealed signature pass Errs
    // explicitly. Default parameters are supported when the default
    // reads only earlier parameters; a default naming its own or a
    // later parameter is a TDZ ReferenceError in JS and is an explicit
    // Err here (the sealed tier has no TDZ sentinel).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(...rest: number[]): number { return rest.length; }\nconsole.log(f(1, 2));\n",
    );
    assert!(r.is_err(), "sealed rest parameter must Err");
    let r = compile_tir_source(
        "export function f(x: number = x): number { return x; }\nconsole.log(f());\n",
    );
    assert!(
        r.is_err(),
        "sealed default parameter self-reference must Err"
    );
    let r = compile_tir_source(
        "export function f(a: number = b, b: number = 1): number { return a + b; }\nconsole.log(f());\n",
    );
    assert!(
        r.is_err(),
        "sealed default parameter later-param TDZ must Err"
    );
}

#[test]
fn err_message_snapshots() {
    // Consolidated Err-message substrings across tiers: sealed
    // unknown-function and break-outside-loop messages (D0's
    // break message is pinned in anagama-lower-dyn tests).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r =
        compile_source("export function f(): number { return nosuchfn(1); }\nconsole.log(f());\n");
    let e = match r {
        Err(es) => es.join(";"),
        Ok(_) => panic!("expected Err"),
    };
    assert!(
        e.contains("unknown function {name}") || e.contains("nosuchfn"),
        "got: {e}"
    );
    let r = compile_source("export function f(): number { break; return 0; }\nconsole.log(f());\n");
    let e = match r {
        Err(es) => es.join(";"),
        Ok(_) => panic!("expected Err"),
    };
    assert!(e.contains("break outside loop"), "got: {e}");
}

#[test]
fn arguments_sealed_err() {
    // Sealed tier has no `arguments` binding (env miss) — explicit
    // Err pinned (D0 supports it, Batch BM/BN).
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let r = compile_source(
        "export function f(a: number): number { return arguments[0]; }\nconsole.log(f(1));\n",
    );
    assert!(r.is_err(), "sealed arguments must Err, got ok");
}

#[test]
fn test262_skeleton_subset() {
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let node = node_bin();
    let dir = std::env::temp_dir().join(format!("anagama-t262-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut passed = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for case in CASES {
        let p = match compile_source(case.ts) {
            Ok(p) => p,
            Err(e) => {
                failures.push(format!("{}: compile {e:?}", case.name));
                continue;
            }
        };
        let (t0v, lines0) = anagama_driver::run_t0(&p, "main", &[]).unwrap();
        let _ = t0v;
        let t0_line = lines0.join("\n");
        let mut c = match compile_clif(&p) {
            Ok(c) => c,
            Err(e) => {
                failures.push(format!("{}: clif compile {e}", case.name));
                continue;
            }
        };
        let clif_val = c.call("calc", &[]).unwrap();
        let clif_line = match clif_val {
            Scalar::F64(n) => anagama_interp::Value::Num(n).to_display(),
            // String results: compare by length (host string layout [len][bytes]).
            Scalar::Ptr(ptr) => format!("len={}", anagama_cg_clif::host::str_len_pub(ptr)),
            _ => "void".into(),
        };
        let t0_cmp = if matches!(clif_val, Scalar::Ptr(_)) {
            format!("len={}", t0_line.len())
        } else {
            t0_line.clone()
        };
        // Node oracle on the type-erased twin.
        let node_line: Option<String> = node.as_ref().map(|bin| {
            let mut f = dir.join(format!("{}.js", case.name));
            let compiled = tsgo_bin().map(|tsgo| {
                let tsf = dir.join(format!("{}.ts", case.name));
                std::fs::write(&tsf, case.ts).unwrap();
                let _out = Command::new(&tsgo)
                    .args([
                        tsf.to_str().unwrap(),
                        "--outDir",
                        dir.to_str().unwrap(),
                        "--module",
                        "commonjs",
                        "--target",
                        "es2022",
                    ])
                    .output()
                    .unwrap();
                let produced = dir.join(format!("{}.js", case.name));
                if produced.exists() {
                    f = produced;
                    true
                } else {
                    false
                }
            });
            if compiled != Some(true) {
                f = dir.join(format!("{}.mjs", case.name));
                // Fallback: strip type-alias lines + `: number|string|boolean` annotations.
                let erased: String = case
                    .ts
                    .lines()
                    .filter(|l| {
                        let l = l.trim();
                        !(l.starts_with("export type ") || l.starts_with("type "))
                    })
                    .map(|l| {
                        l.replace(": number", "")
                            .replace(": string", "")
                            .replace(": boolean", "")
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                std::fs::write(&f, erased).unwrap();
            }
            let out = Command::new(bin).arg(&f).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        });
        let ok = t0_cmp == clif_line && node_line.as_deref().map(|n| n == t0_line).unwrap_or(true);
        if ok {
            passed += 1;
        } else {
            failures.push(format!(
                "{}: t0={t0_line:?} clif={clif_line:?} node={node_line:?}",
                case.name
            ));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!(
        "test262-skeleton: {passed}/{} passed (node={})",
        CASES.len(),
        node.is_some()
    );
    for f in &failures {
        println!("FAIL {f}");
    }
    assert_eq!(
        passed,
        CASES.len(),
        "skeleton subset must pass fully; failures={failures:?}"
    );
}

const T0_CLOSURE_CASES: &[(&str, &str)] = &[
    (
        "t0-closure-capture",
        "function make(n: number): any { return function(x: number): number { return x + n; }; }\nconst add = make(41);\nconsole.log(add(1));\nconsole.log(make(10)(5));\n",
    ),
    (
        "t0-closure-mutable",
        "function counter(): any {\n  let n: number = 0;\n  return function(): number { n = n + 1; return n; };\n}\nconst c = counter();\nconsole.log(c());\nconsole.log(c());\nconsole.log(c());\n",
    ),
    (
        "t0-closure-param-mutate",
        "function f(a: number): any {\n  return function(): number { a = a + 2; return a; };\n}\nconst g = f(10);\nconsole.log(g());\nconsole.log(g());\n",
    ),
    (
        "t0-closure-nested",
        "function outer(a: number): any {\n  const mid = function(b: number): any {\n    return function(c: number): number { return a + b + c; };\n  };\n  return mid;\n}\nconst h = outer(1);\nconst k = h(2);\nconsole.log(k(3));\n",
    ),
    (
        "t0-closure-loop-let",
        "function vals(): number {\n  let total: number = 0;\n  const fs: any[] = [null, null, null];\n  for (let i: number = 0; i < 3; i++) {\n    fs[i] = function(): number { return i; };\n  }\n  for (let k: number = 0; k < 3; k++) {\n    const f: any = fs[k];\n    total = total * 10 + f();\n  }\n  return total;\n}\nconsole.log(vals());\n",
    ),
    (
        "t0-closure-loop-body-let",
        "function vals(): number {\n  let total: number = 0;\n  const fs: any[] = [null, null, null];\n  for (let i: number = 0; i < 3; i++) {\n    let j: number = i * 10;\n    fs[i] = function(): number { return j; };\n  }\n  for (let k: number = 0; k < 3; k++) {\n    const f: any = fs[k];\n    total = total + f();\n  }\n  return total;\n}\nconsole.log(vals());\n",
    ),
    (
        "t0-closure-arrow-iife",
        "function outer(a: number): any { return (b: number): number => a + b; }\nconst f = outer(20);\nconsole.log(f(22));\nconst q = (function(x: number): number { return x * 3; })(14);\nconsole.log(q);\n",
    ),
    (
        "t0-any-typeof-dynamic",
        "function what(x: any): string { return typeof x; }\nconsole.log(what(1));\nconsole.log(what(\"a\"));\nconsole.log(what(true));\nconsole.log(what(null));\nconsole.log(what(undefined));\nlet a: any = \"a\".codePointAt(9);\nconsole.log(typeof a);\nlet b: any = \"a\".codePointAt(0);\nconsole.log(typeof b);\n",
    ),
    (
        "t0-any-dynamic-method",
        "const o: any = { base: 10, add(x: number): number { return this.base + x; } };\nconsole.log(o.add(5));\nconst box: any = { f: (x: number): number => x * 2 };\nconsole.log(box.f(21));\n",
    ),
    (
        "t0-closure-identity-typeof",
        "const a = function(): number { return 1; };\nconst b = function(): number { return 1; };\nconst c = a;\nconsole.log(a === b);\nconsole.log(a === c);\nconsole.log(typeof a);\nconsole.log(typeof a === \"function\");\nfunction top(): number { return 2; }\nconsole.log(top === top);\nconsole.log(typeof top);\n",
    ),
    (
        "t0-closure-named-recursion",
        "const g = function has(v: number): number { return v === 0 ? 1 : has(v - 1) + 1; };\nconsole.log(g(5));\n",
    ),
    (
        "t0-closure-try-catch",
        "function f(): number {\n  let n: number = 1;\n  const get = function(): number { return n; };\n  try { n = n + 4; } catch (e) { n = 0; }\n  return get();\n}\nconsole.log(f());\nfunction g(): number {\n  let out: number = 0;\n  try { throw 7; } catch (e) {\n    const get = function(): number { return e; };\n    out = get();\n  }\n  return out;\n}\nconsole.log(g());\n",
    ),
    (
        "t0-closure-object-field",
        "function make(n: number): any {\n  const inc = function(): number { return n + 1; };\n  return { f: inc };\n}\nconst box = { f: function(): number { return 41; } };\nconsole.log(box.f());\n",
    ),
    (
        "t0-closure-array-index",
        "const fs: any[] = [null, null];\nfs[0] = function(): number { return 11; };\nfs[1] = function(): number { return 22; };\nconst a: any = fs[0];\nconst b: any = fs[1];\nconsole.log(a() + b());\n",
    ),
    (
        "t0-closure-while-shared",
        "function countdown(): any {\n  let n: number = 3;\n  return function(): number { const v: number = n; n = n - 1; return v; };\n}\nconst d = countdown();\nconsole.log(d(), d(), d());\n",
    ),
    (
        "t0-nested-fndecl",
        "function outer(): number {\n  function inner(x: number): number { return x + 1; }\n  return inner(41);\n}\nconsole.log(outer());\nfunction cap(): any {\n  let n: number = 41;\n  function inner2(): number { return n + 1; }\n  return inner2;\n}\nconst g = cap();\nconsole.log(g());\n",
    ),
    (
        "t0-nested-fn-hoist",
        "function hoist(): number {\n  return inner() + inner2();\n  function inner(): number { return 20; }\n  function inner2(): number { return 22; }\n}\nconsole.log(hoist());\n",
    ),
    (
        "t0-nested-fn-recursion",
        "function rec(): number {\n  function fact(n: number): number { return n < 2 ? 1 : n * fact(n - 1); }\n  return fact(5);\n}\nconsole.log(rec());\n",
    ),
    (
        "t0-nested-fn-mutual",
        "function mutual(): number {\n  function isEven(n: number): number { if (n === 0) { return 1; } return isOdd(n - 1); }\n  function isOdd(n: number): number { if (n === 0) { return 0; } return isEven(n - 1); }\n  return isEven(10) * 10 + isOdd(10);\n}\nconsole.log(mutual());\n",
    ),
    (
        "t0-fnval-arrow-cond",
        "const isPos = (x: number) => x > 0;\nif (isPos(3)) { console.log(\"pos\"); } else { console.log(\"neg\"); }\nif (isPos(-1)) { console.log(\"pos\"); } else { console.log(\"neg\"); }\nconst n = isPos(5) ? 10 : 20;\nconsole.log(n);\nlet c = 0;\nfor (let i = 0; i < 8; i++) { if (isPos(i - 2)) { c = c + 1; } }\nconsole.log(c);\n",
    ),
    (
        "t0-fnval-fnexpr-typed",
        "const even = function(n: number): boolean { return n % 2 === 0; };\nconsole.log(even(4) ? \"yes\" : \"no\");\nconst pick = (n: number) => n > 0 ? \"pos\" : \"neg\";\nconst s: string = pick(2);\nconsole.log(s, pick(-2));\nfunction twice(v: number): number { return v * 2; }\nconst sum = (a: number, b: number) => a + b;\nconsole.log(twice(sum(1, 2)));\n",
    ),
    (
        "t0-fnval-nested-decl-typed",
        "function check(n: number): string {\n  function isBig(v: number): boolean { return v > 10; }\n  return isBig(n) ? \"big\" : \"small\";\n}\nconsole.log(check(20), check(3));\nfunction countBig(): number {\n  function isBig(v: number): boolean { return v > 10; }\n  let c = 0;\n  for (let i = 0; i < 20; i++) { if (isBig(i)) { c = c + 1; } }\n  return c;\n}\nconsole.log(countBig());\n",
    ),
    (
        "t0-fnval-chain",
        "console.log(((x: number) => x + 1)(41));\nconst mk = (n: number) => (x: number) => x + n;\nconst add5 = mk(5);\nconsole.log(add5(1));\nconsole.log(mk(10)(5));\nconsole.log(add5(2) > 3 ? \"gt\" : \"le\");\nconst box = { f: function(): number { return 41; } };\nconsole.log(box.f() > 40 ? \"y\" : \"n\");\nfunction dbl(x: number): number { return x * 2; }\nconst fn = dbl;\nconsole.log(fn(21));\nconsole.log(fn(2) > 3 ? \"y\" : \"n\");\n",
    ),
    (
        "t0-default-top-level",
        "function add(a: number, b: number = 10): number { return a + b; }\nconsole.log(add(1), add(1, 2), add(1, undefined));\nfunction pick(v: number = 9): number { return v; }\nconsole.log(pick(0), pick(undefined));\nfunction flag(b: boolean = true): boolean { return b; }\nconsole.log(flag(), flag(false));\n",
    ),
    (
        "t0-default-fn-values",
        "const f = (a: number = 3, b: number = 4) => a * b;\nconsole.log(f(), f(2), f(2, 5), f(undefined, 5), f(0, 0));\nconst g = function(x: number = 7): number { return x + 1; };\nconsole.log(g(), g(1), g(undefined));\n",
    ),
    (
        "t0-default-prev-param",
        "const g = (a: number, b: number = a + 1) => a * 10 + b;\nconsole.log(g(4), g(4, 2), g(4, undefined));\nfunction scale(base: number, by: number = base * 2): number { return base + by; }\nconsole.log(scale(3), scale(3, 1));\n",
    ),
    (
        "t0-default-lazy",
        "let calls: number = 0;\nconst bump = (): number => { calls = calls + 1; return 7; };\nconst h = (x: number = bump()) => x;\nconsole.log(h(1), h(undefined), h(2), calls);\nfunction mk(n: number): any { return (x: number = n) => x; }\nconst h2 = mk(5);\nconsole.log(h2(), h2(2));\n",
    ),
    (
        "t0-default-captured-param",
        "function counter(): any {\n  return (x: number = 0) => { x = x + 1; return x; };\n}\nconst c = counter();\nconsole.log(c(), c(), c(10), c());\nfunction outer(): number {\n  function inner(a: number, b: number = 5): number { return a * b; }\n  return inner(2) + inner(2, 3);\n}\nconsole.log(outer());\n",
    ),
    (
        "t0-default-string",
        "function greet(name: string = \"world\"): string { return \"hello \" + name; }\nconsole.log(greet(), greet(\"you\"));\nconst tag = (s: string = \"x\") => \"<\" + s + \">\";\nconsole.log(tag(), tag(\"y\"));\n",
    ),
    (
        "t0-default-captured-expr",
        "function outer(n: number): any { return (a: number = n + 1, b: number = a * 2) => a + b; }\nconst h = outer(100);\nconsole.log(h(), h(0), h(undefined, 5));\n",
    ),
    (
        "t0-default-captured-const",
        "const base: number = 5;\nconst f = (a: number = base + 10, b: number = a + 1) => a * 100 + b;\nconsole.log(f(), f(2), f(2, undefined));\n",
    ),
    (
        "t0-closure-missing-args-capture",
        "function mk(n: number): any { return (a: number, b: number = n) => a * 100 + b; }\nconst f = mk(42);\nconsole.log(f(1), f(1, 2));\n",
    ),
    (
        "t0-default-function-value",
        "const defFn = (cb = () => 5) => cb();\nconsole.log(defFn(), defFn(() => 9));\nconst pick = (n: number, flag: boolean = true) => { if (flag) { return n; } return -n; };\nconsole.log(pick(7), pick(7, false));\n",
    ),
    (
        "t0-fnval-return-types",
        "const isEven = (n: number) => n % 2 === 0;\nconsole.log(isEven(2) ? \"even\" : \"odd\");\nconsole.log(isEven(3) ? \"even\" : \"odd\");\nconst box = { f: (x: number) => x + 1 };\nconsole.log(box.f(2) === 3 ? \"ok\" : \"bad\");\nconsole.log(((x: number) => x * 2)(4) === 8);\nfunction inner(n: number): string { function dbl(v: number): number { return v * 2; } return dbl(n) > 5 ? \"hi\" : \"lo\"; }\nconsole.log(inner(3), inner(2));\n",
    ),
    (
        "t0-rest-nested",
        "function outer(a: number): number {\n  function sum(first: number, ...rest: number[]): number { return first + rest.length * 10 + rest[0] + rest[1]; }\n  const f = (...xs: number[]) => xs.length * 100 + xs[0];\n  const g = function(a: number, b: number = 2, ...xs: number[]): number { return a + b + xs.length; };\n  return sum(1, 2, 3) + f(4, 5) + g(1) + a;\n}\nconsole.log(outer(0));\nfunction top(a: number, ...rest: number[]): number { return a + rest.length + rest[0]; }\nconsole.log(top(1, 2, 3));\n",
    ),
    (
        "t0-rest-method",
        "const o = { tag: 10, sum(...xs: number[]) { let t = this.tag; for (const x of xs) { t = t + x; } return t; } };\nconsole.log(o.sum(1, 2, 3));\nconsole.log(o.sum());\n",
    ),
    (
        "t0-method-this",
        "const o = { x: 5, y: 7, sum() { return this.x + this.y; }, scaled(k: number) { return this.sum() * k; } };\nconsole.log(o.sum(), o.scaled(2));\nconst p = { n: 10, double: function(): number { return this.n * 2; } };\nconsole.log(p.double());\nconst c = { n: 1, inc() { this.n = this.n + 1; return this.n; }, getter() { return () => this.n; } };\nconsole.log(c.inc(), c.n);\nconst g = c.getter();\nconsole.log(g(), c.inc());\n",
    ),
    (
        "t0-map-set-user-iter",
        "const iterable = { i: 0, [Symbol.iterator]() { return this; }, next() { this.i = this.i + 1; return { value: this.i, done: this.i > 3 }; } };\nconst s = new Set(iterable);\nconsole.log(s.size, s.has(2), s.has(9));\nfor (const v of s) { console.log(v); }\nconst pairs = { i: 0, [Symbol.iterator]() { return this; }, next() { this.i = this.i + 1; return { value: [this.i, this.i * 10], done: this.i > 2 }; } };\nconst m = new Map(pairs);\nconsole.log(m.size, m.get(1), m.get(2));\n",
    ),
    (
        "t0-fnval-propagated",
        "function makeCheck(lim: number): any { return (x: number) => x > lim; }\nconst chk: any = makeCheck(0);\nconsole.log(chk(1) ? \"y\" : \"n\");\nconsole.log(chk(-1) ? \"y\" : \"n\");\nconst add = (a: number) => (b: number) => a + b;\nconst a5 = add(5);\nconsole.log(a5(2) + 1);\nconst box = { f: (n: number) => n * 3 };\nconsole.log(box.f(2) + 1);\nconst arr: any[] = [(x: number) => x - 1];\nconsole.log(arr[0](10) - 1);\nfunction makePrefix(): any { return (s: string = \"\") => s + \"!\"; }\nconst pfx: any = makePrefix();\nconsole.log(pfx(\"hi\") + \"\");\nconsole.log(pfx(\"hi\") === \"hi!\");\n",
    ),
    (
        "t0-closure-array-return",
        "function outer2(): any[] {\n  let n: number = 1;\n  const fn = (x: number = n + 1) => { n = n + 2; return x; };\n  return [fn, () => n];\n}\nconst pair: any[] = outer2();\nconst f0: any = pair[0];\nconst f1: any = pair[1];\nconsole.log(f0(), f0(), f1());\n",
    ),
    (
        "t0-call-apply-bind-fn",
        "function sum(a: number, b: number): number { return a + b; }\nconsole.log(sum.call(null, 1, 2));\nconsole.log(sum.apply(null, [3, 4]));\nconst add10 = sum.bind(null, 10);\nconsole.log(add10(5), add10(5, 99));\nconst plain = sum.bind(null);\nconsole.log(plain(7, 8));\nconst other = sum.bind(null);\nconsole.log(plain === plain, plain === other, typeof plain);\nconst inc = (x: number) => x + 1;\nconsole.log(inc.call(null, 5), inc.apply(null, [6]));\nconst inc10 = inc.bind(null, 10);\nconsole.log(inc10());\n",
    ),
    (
        "t0-call-nonfunction-throws",
        "try { const x: any = 5; x.call(null); console.log(\"no\"); } catch (e) { console.log(\"caught\"); }\ntry { function f(a: number): number { return a; } const bad: any = 5; f.apply(null, bad); console.log(\"no\"); } catch (e) { console.log(\"caught\"); }\n",
    ),
    (
        "t0-call-apply-bind-rest",
        "function collect(head: number, ...rest: number[]): number { return head + rest.length * 100 + rest[0]; }\nconsole.log(collect.call(null, 1, 2, 3));\nconsole.log(collect.apply(null, [4, 5, 6, 7]));\nconst c = collect.bind(null, 8, 9);\nconsole.log(c(10, 11));\nconst d = collect.bind(null, 12);\nconsole.log(d(1));\nfunction count(...xs: number[]): number { return xs.length; }\nconsole.log(count.apply(null), count.apply(null, undefined), count.apply(null, [1, 2]));\nfunction outer(a: number): number {\n  function inner(base: number, ...xs: number[]): number { return a + base + xs.length; }\n  return inner.call(null, 5, 6, 7) + inner.apply(null, [8, 9]);\n}\nconsole.log(outer(1));\nconst g = (n: number, ...xs: number[]) => n * 100 + xs.length;\nconst gb = g.bind(null, 3);\nconsole.log(gb(), gb(1, 2), g.call(null, 4, 5));\n",
    ),
    (
        "t0-method-call-apply-bind",
        "const o = { base: 10, add(a: number, b: number): number { return this.base + a + b; }, inc(k: number): number { this.base = this.base + k; return this.base; } };\nconsole.log(o.add.call(o, 1, 2));\nconsole.log(o.add.apply(o, [3, 4]));\nconst ba = o.add.bind(o, 5);\nconsole.log(ba(6), ba(1, 2));\nconst g = o.add;\nconsole.log(g.call(o, 2, 3));\nconsole.log(g.apply(o, [4, 5]));\nconst bg = g.bind(o, 6);\nconsole.log(bg(7));\nconsole.log(o.inc.call(o, 5), o.base);\nconst bi = o.inc.bind(o, 1);\nconsole.log(bi(), o.base);\n",
    ),
    (
        "t0-method-bound-this",
        "const a = { n: 1, read(): number { return this.n; } };\nconst b = { n: 2 };\nconst f = a.read;\nconst fb = f.bind(a);\nconsole.log(fb(), fb.call(b), fb.apply(b, []));\nconst gb = a.read.bind(b);\nconsole.log(gb());\nconst first = f.bind(a, 0);\nconst second = first.bind(b);\nconsole.log(second(), second.call(b));\n",
    ),
    (
        "t0-method-this-closure-bind",
        "const box = { n: 3, getter(): any { return () => this.n; } };\nconst g = box.getter;\nconst bound = g.bind(box);\nconst fn = bound();\nconsole.log(fn(), box.getter.call(box)());\n",
    ),
    (
        "t0-method-rest-call-apply-bind",
        "const m = { tag: 10, sum(...xs: number[]): number { let t = this.tag; for (const x of xs) { t = t + x; } return t; } };\nconsole.log(m.sum.call(m, 1, 2, 3));\nconsole.log(m.sum.apply(m, [4, 5]));\nconst b = m.sum.bind(m, 10);\nconsole.log(b(20), b());\nconst g = m.sum;\nconsole.log(g.apply(m, [1]));\n",
    ),
    (
        "t0-any-method-call",
        "const box: any = { n: 7, read(): number { return this.n; } };\nconst r = box.read;\nconsole.log(r.call(box), r.apply(box, []));\nconst rb = r.bind(box);\nconsole.log(rb());\n",
    ),
    (
        "t0-fn-this-call-apply-bind",
        "function sumThis(a: number): number { return this.base + a; }\nconsole.log(sumThis.call({ base: 10 }, 5));\nconsole.log(sumThis.apply({ base: 20 }, [6]));\nconst b = sumThis.bind({ base: 30 });\nconsole.log(b(7));\nconst f = function(a: number): number { return this.k + a; };\nconsole.log(f.call({ k: 100 }, 1), f.apply({ k: 200 }, [2]));\nconst bf = f.bind({ k: 300 }, 3);\nconsole.log(bf());\nfunction plain(a: number): number { return a * 2; }\nconsole.log(plain(5));\n",
    ),
    (
        "t0-typed-fn-local-var",
        "const inc: (x: number) => number = (x: number) => x + 1;\nconsole.log(inc(41));\nlet f: (x: number) => number = (x: number) => x * 2;\nf = (x: number) => x * 3;\nconsole.log(f(4));\n",
    ),
    (
        "t0-typed-fn-params-returns",
        "function apply(cb: (x: number) => number, v: number): number { return cb(v) + 1; }\nfunction make(): (x: number) => number { return (x: number) => x + 10; }\nconsole.log(apply(make(), 5));\nconst g = make();\nconsole.log(g(1) + 1);\n",
    ),
    (
        "t0-typed-fn-fields-arrays",
        "const o: { cb: (x: number) => number; k: number } = { cb: (x: number) => x - 1, k: 3 };\nconsole.log(o.cb(10), o.k);\nconst fs: ((x: number) => number)[] = [(x: number) => x + 1, (x: number) => x * 2];\nconsole.log(fs[0](5), fs[1](5));\nfunction mkFs(): ((x: number) => number)[] { return [(x: number) => x + 2]; }\nconsole.log(mkFs()[0](10) + 1);\n",
    ),
    (
        "t0-typed-fn-two-fields",
        "const o: { a: (x: number) => number; b: (x: number) => number } = { a: (x: number) => x + 1, b: (x: number) => x * 2 };\nconsole.log(o.a(3), o.b(3));\n",
    ),
    (
        "t0-typed-fn-method-field",
        "const o: { n: number; add(x: number): number } = { n: 10, add(x: number): number { return this.n + x; } };\nconsole.log(o.add(5));\n",
    ),
    (
        "t0-typed-fn-void-bind",
        "const noop: (x: number) => void = (x: number) => {};\nnoop(1);\nfunction add(a: number, b: number): number { return a + b; }\nconst bound: (x: number) => number = add.bind(null, 10);\nconsole.log(bound(5) + 1);\n",
    ),
    (
        "t0-typed-fn-alias",
        "type F = (x: number) => number;\nconst f: F = (x: number) => x + 5;\nconsole.log(f(10) + 1);\n",
    ),
    (
        "t0-typed-fn-union-null",
        "type MaybeF = ((x: number) => number) | null;\nconst field: { cb: MaybeF; tag: number } = { cb: (x: number) => x + 1, tag: 7 };\nconsole.log(field.cb(4), field.tag);\nconst list: MaybeF[] = [(x: number) => x * 2, null];\nconsole.log(list[0](5));\nconst bound: (x: number) => number = field.cb.bind(null, 3);\nconsole.log(bound());\nconst id: MaybeF = field.cb;\nconsole.log(id(10));\nfunction run(f: MaybeF, v: number): number { return f(v) + 2; }\nconsole.log(run((x: number) => x * 3, 4));\n",
    ),
    (
        "t0-typed-fn-union-returns",
        "type F = ((x: number) => number) | ((x: number) => string);\nfunction pick(flag: boolean): F {\n  if (flag) { return (x: number) => x + 1; }\n  return (x: number) => \"hi\";\n}\nconst a = pick(true);\nconst b = pick(false);\nconsole.log(a(2));\nconsole.log(b(3));\n",
    ),
    (
        "t0-typed-fn-call-signature",
        "const f: { (x: number): number } = (x: number) => x + 2;\nconsole.log(f(3));\nfunction apply(cb: { (x: number): number }, v: number): number { return cb(v) * 2; }\nconsole.log(apply((x: number) => x + 1, 5));\n",
    ),
    (
        "t0-typed-fn-constructor-type",
        "type Ctor = new () => number;\nfunction useCtor(c: Ctor, v: number): number { return v + 1; }\nfunction C(): number { return 2; }\nconsole.log(useCtor(C, 4));\n",
    ),
    (
        "t0-dyn-fn-any-fields",
        "const anyObj: any = {};\nanyObj.f = (x: number): number => x + 1;\nconsole.log(anyObj.f(2));\nconst k: string = \"f\";\nconsole.log(anyObj[k](3));\nconst typed: { f: any } = { f: (x: number): number => x * 2 };\nconsole.log(typed.f(4));\ntyped.f = (x: number): number => x * 3;\nconsole.log(typed.f(4));\n",
    ),
    (
        "t0-dyn-fn-any-arrays",
        "const arr: any[] = [1, (x: number): number => x + 2];\nconsole.log(arr[1](3));\nconst dyn: any = [null, (x: number): number => x * 4];\nconsole.log(dyn[1](5));\ndyn[0] = (x: number): number => x - 1;\nconsole.log(dyn[0](10));\n",
    ),
    (
        "t0-dyn-fn-any-cond",
        "function apply(cb: any, v: number): any { if (cb) { return cb(v); } return v; }\nconsole.log(apply((x: number): number => x + 1, 5));\nconsole.log(apply(null, 5));\nconst f: any = (x: number): number => x + 2;\nconst g = f || ((x: number): number => x * 2);\nconsole.log(g(3));\nconst p: any = null;\nconst q = p || ((x: number): number => x * 3);\nconsole.log(q(4));\nconst flag: boolean = true;\nconst t: any = flag ? (x: number): number => x + 1 : 5;\nconsole.log(t(5));\n",
    ),
    (
        "t0-dyn-fn-any-union-return",
        "type UF = ((x: number) => number) | number;\nconst flag: boolean = true;\nconst uf: UF = flag ? (x: number): number => x + 1 : 9;\nconsole.log(uf(2));\nconst u: any | null = (x: number): number => x + 5;\nconsole.log(u(6));\ntype MaybeF2 = ((x: number) => number) | null;\nconst mf: MaybeF2 = (x: number): number => x + 2;\nconsole.log(mf === null ? 0 : mf(3));\n",
    ),
];

const D0_TYPED_SIG_CASES: &[(&str, &str)] = &[
    (
        "d0-typed-ctor-signature",
        "class Point {\n  x: number;\n  constructor(x: number) { this.x = x; }\n}\nconst P: new (x: number) => Point = Point;\nconsole.log(new P(7).x);\nfunction build(K: new (x: number) => Point): number { return new K(3).x; }\nconsole.log(build(Point));\n",
    ),
    (
        "d0-typed-union-call-signature",
        "type Handler = ((x: number) => number) | null;\ntype Callable = { (x: number): number };\nconst h: Handler = (x: number) => x + 1;\nconst c: Callable = (x: number) => x * 2;\nconsole.log(h === null ? 0 : h(5));\nconsole.log(c(5));\nfunction use(cb: Callable, v: number): number { return cb(v) + 1; }\nconsole.log(use((x: number) => x + 10, 4));\n",
    ),
];

fn erase_ts_annotations(src: &str) -> String {
    src.lines()
        .map(|l| {
            l.replace("type F = (x: number) => number;", "")
                .replace(
                    "type F = ((x: number) => number) | ((x: number) => string);",
                    "",
                )
                .replace("type MaybeF = ((x: number) => number) | null;", "")
                .replace("type MaybeF2 = ((x: number) => number) | null;", "")
                .replace("type UF = ((x: number) => number) | number;", "")
                .replace("type Ctor = new () => number;", "")
                .replace(": any | null", "")
                .replace("type Handler = ((x: number) => number) | null;", "")
                .replace("type Callable = { (x: number): number };", "")
                .replace(": { cb: MaybeF; tag: number }", "")
                .replace(": { f: any }", "")
                .replace(": { (x: number): number }", "")
                .replace(": new (x: number) => Point", "")
                .replace(": MaybeF[]", "")
                .replace(": MaybeF2", "")
                .replace(": MaybeF", "")
                .replace(": Ctor", "")
                .replace(": Handler", "")
                .replace(": Callable", "")
                .replace(": { cb: (x: number) => number; k: number }", "")
                .replace(
                    ": { a: (x: number) => number; b: (x: number) => number }",
                    "",
                )
                .replace(": { n: number; add(x: number): number }", "")
                .replace(": ((x: number) => number)[]", "")
                .replace(": (x: number) => void", "")
                .replace(": (x: number) => number", "")
                .replace(": F", "")
                .replace(": UF", "")
                .replace(": number[]", "")
                .replace(": string[]", "")
                .replace(": any[]", "")
                .replace(": number", "")
                .replace(": string", "")
                .replace(": boolean", "")
                .replace(": any", "")
                .replace(": void", "")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn t0_closures_vs_node() {
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let node = node_bin();
    let dir = std::env::temp_dir().join(format!("anagama-t0clos-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut failures: Vec<String> = Vec::new();
    for (name, ts) in T0_CLOSURE_CASES {
        // Function values are T0-only ops, so the pipeline is built through
        // TIR (the LIR conversion deliberately rejects them), with the same
        // native iterator-protocol desugar as compile_tir_source.
        let outcome = anagama_syntax::parse_source_with_for_of(
            ts,
            anagama_syntax::ForOfLowering::NativeProtocol,
        );
        let mut hard: Vec<String> = outcome.errors.to_vec();
        let resolved = anagama_types::best_effort(ts, &outcome.module);
        let tir = match anagama_lower::lower_module(&outcome.module, &resolved) {
            Ok(m) => {
                if let Err(e) = anagama_tir::validate(&m) {
                    hard.extend(e);
                }
                m
            }
            Err(e) => {
                failures.push(format!("{name}: lower {e:?}"));
                continue;
            }
        };
        if !hard.is_empty() {
            failures.push(format!("{name}: syntax {hard:?}"));
            continue;
        }
        let (_, lines) = match anagama_driver::run_t0_module(&tir, "main", &[], None) {
            Ok(v) => v,
            Err(e) => {
                failures.push(format!("{name}: t0 {e}"));
                continue;
            }
        };
        let t0 = lines.join("\n");
        if let Some(bin) = &node {
            let f = dir.join(format!("{name}.mjs"));
            std::fs::write(&f, erase_ts_annotations(ts)).unwrap();
            let out = Command::new(bin).arg(&f).output().unwrap();
            assert!(
                out.status.success(),
                "{name}: node {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let node_out = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if t0 != node_out {
                failures.push(format!("{name}: t0={t0:?} node={node_out:?}"));
            }
        } else {
            failures.push(format!("{name}: node unavailable"));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        failures.is_empty(),
        "t0 closures must match node; failures={failures:?}"
    );
}

const D0_RUNTIME_EDGE_CASES: &[(&str, &str)] = &[
    (
        "d0-edge-aggregate-error-edge",
        r#"const a = new AggregateError([1, 2, 'x'], 'many');
console.log(a.name, a.message, a.errors.length, a.errors.join(','), a instanceof Error, a instanceof AggregateError);
console.log(String(a));
const empty = new AggregateError([]);
console.log(empty.message === '', empty.errors.length);
const a2 = AggregateError([3], 'm');
console.log(a2 instanceof AggregateError, a2.errors[0]);
console.log(Object.keys(a).includes('errors'), a.errors === a.errors);
"#,
    ),
    (
        "d0-edge-array-at-edge",
        r#"const a = [10, 20, 30];
console.log(a.at(0), a.at(-1), a.at(3), a.at(-4));
console.log([].at(0));
try { console.log(Array.prototype.at.call({ 0: 'x', length: 2 }, 0)); } catch (e) { console.log('obj', e.name); }
try { console.log(Array.prototype.at.call('abc', -1)); } catch (e) { console.log('str', e.name); }
"#,
    ),
    (
        "d0-edge-array-edge-more",
        r#"const a = [1, 2, 3, 4];
console.log(a.copyWithin(0, 2).join(','));
const s = [1, 2, 3, 4];
console.log(JSON.stringify(s.splice(1, 2, 9)), s.join(','));
const b = [1, 2, 3];
b.length = 1;
console.log(b.join(','), b.length);
const c = {0: 'a', 1: 'b', length: 2};
console.log(Array.prototype.map.call(c, (x) => x + '!').join(','));
console.log(Array.prototype.slice.call(c, 1).join(','));
const nested = [1, [2, [3, [4]]]];
console.log(JSON.stringify(nested.flat(1)), JSON.stringify(nested.flat(2)), JSON.stringify(nested.flat(Infinity)));
console.log([3,1,2].sort((a,b)=>a-b).join(','), [1,2,3].findLast((x)=>x<3));
console.log([].every(()=>false), [].some(()=>true), JSON.stringify([].flat()));
"#,
    ),
    (
        "d0-edge-array-from-iterable",
        r#"console.log(Array.from('abc').join(','));
console.log(Array.from([1,2,3], (x, i) => x * 10 + i).join(','));
console.log(Array.from({length: 3}, (_, i) => i).join(','));
const it = { *[Symbol.iterator]() { yield 4; yield 5; } };
console.log(Array.from(it).join(','));
console.log(Array.of(7).length, Array.of().length);
console.log(Array(3).length, 0 in Array(3), Array(1, 2).join(','));
"#,
    ),
    (
        "d0-edge-array-splice-holes",
        r#"const a = [1, , 3, undefined];
console.log(a.length, 1 in a, a[1], a[3]);
console.log(JSON.stringify(a));
console.log(a.indexOf(undefined), a.includes(undefined));
console.log(a.flat().length, JSON.stringify(a.flat()));
const b = [3, 1, 20, 10];
console.log(b.sort().join(','), b.toSorted((x, y) => x - y).join(','), b.join(','));
console.log(b.slice().reverse().join(','), b.toReversed().join(','));
console.log([1,2,3].with(1, 9).join(','), [1,2,3].toSpliced(1, 1, 8, 9).join(','));
"#,
    ),
    (
        "d0-edge-async-finally-order",
        r#"const log = [];
async function f() {
  try { log.push('try'); await Promise.resolve(); throw new Error('x'); }
  catch (e) { log.push('catch:' + e.message); return 'ret'; }
  finally { log.push('finally'); }
}
async function g() {
  try { return 1; } finally { log.push('gfin'); await Promise.resolve(); log.push('gfin2'); }
}
async function h() { throw new Error('h'); }
(async () => {
  log.push('start');
  console.log(await f());
  console.log(await g());
  try { await h(); } catch (e) { log.push('hcaught'); }
  log.push('end');
  console.log(log.join(','));
})();
"#,
    ),
    (
        "d0-edge-async-iteration",
        r#"async function* g() { yield 1; yield await Promise.resolve(2); return 3; }
(async () => {
  for await (const v of g()) console.log('v', v);
  const it = g();
  console.log(JSON.stringify(await it.next()));
  const r = g();
  console.log(JSON.stringify(await r.return(9)));
  async function* h() { try { yield 1; yield 2; } finally { console.log('fin'); } }
  for await (const v of h()) { console.log('h', v); break; }
  console.log('done');
})();
"#,
    ),
    (
        "d0-edge-class-advanced",
        r#"const key = 'dyn';
class A {
  [key]() { return 'dyn'; }
  static get [key + 'S']() { return 'S'; }
  get v() { return 1; }
  set v(x) { this._v = x; }
}
const a = new A();
a.v = 9;
console.log(a.dyn(), A.dynS, a.v, a._v);
const d = Object.getOwnPropertyDescriptor(A.prototype, 'v');
console.log(typeof d.get, typeof d.set, d.enumerable, d.configurable);
console.log(Object.getOwnPropertyDescriptor(A.prototype, 'dyn').enumerable);
class B { #x = 1; getX() { return this.#x; } }
class C extends B { getX2() { return this.getX() + 1; } }
console.log(new C().getX2());
const m = new B().getX;
try { console.log(m()); } catch (e) { console.log('brand', e.name); }
class D { static #v = 0; static inc() { return ++D.#v; } }
console.log(D.inc(), D.inc());
class E extends B { #own = 5; sum() { return this.getX() + this.#own; } }
console.log(new E().sum());
"#,
    ),
    (
        "d0-edge-class-fields-order",
        r#"class A {
  a = 1;
  b = this.a + 1;
  ['c' + 2] = 3;
  static s = 10;
  static t = A.s + 5;
}
const x = new A();
console.log(x.a, x.b, x.c2, A.s, A.t);
console.log(Object.keys(x).join(','));
class B { x = 1; constructor(x) { this.y = x; } }
console.log(JSON.stringify(new B(2)));
const f = new A();
console.log(f !== new A(), f.a);
"#,
    ),
    (
        "d0-edge-class-private-static",
        r#"class A {
  #x = 1;
  static #count = 0;
  #bump() { this.#x += 1; return this; }
  static make() { A.#count++; return new A().#bump(); }
  get x() { return this.#x; }
  static count() { return A.#count; }
  static hasX(o) { return #x in o; }
}
const a = A.make();
console.log(a.x, A.count(), A.hasX(a), A.hasX({}));
try { A.hasX(1); } catch (e) { console.log(e.name); }
class B { #v; constructor(v) { this.#v = v; } get v() { return this.#v; } set v(x) { this.#v = x; } }
const b = new B(4);
b.v = 9;
console.log(b.v);
const out = (function () { class L { #p = 5; static get(o) { return o.#p; } } return L.get(new L()); })();
console.log(out);
"#,
    ),
    (
        "d0-edge-class-private",
        r#"class C {
  #x = 1;
  static #s = 2;
  #inc() { this.#x++; return this.#x; }
  bump() { return this.#inc(); }
  get x() { return this.#x; }
  static get s() { return C.#s; }
  static has(o) { return #x in o; }
  static read(o) { try { return o.#x; } catch (e) { return e.name; } }
}
const c = new C();
console.log(c.x, typeof c.bump, c.bump(), c.x);
console.log(C.s, C.has(c), C.has({}), C.read(c), C.read({}));
class D { #v; constructor(v) { this.#v = v; } get v() { return this.#v; } set v(x) { this.#v = x; } }
const d = new D(4);
d.v = 9;
console.log(d.v);
console.log(Object.keys(c).length);
"#,
    ),
    (
        "d0-edge-class-static-block",
        r#"const log = [];
class A {
  static x = 1;
  static { log.push('block1:' + this.x); this.y = 2; }
  static { log.push('block2:' + this.y); }
  static z = (log.push('z'), 3);
}
console.log(log.join(','), A.y, A.z);
const obj = { a: 1, b: 2 };
console.log(JSON.stringify(obj));
class B { static { this.self = this; } }
console.log(B.self === B);
"#,
    ),
    (
        "d0-edge-class-super-errors",
        r#"class C { m() { return 'C'; } }
try { class E extends C { constructor() {} } new E(); } catch (e) { console.log('nosuper', e.name); }
try { class F extends C { constructor() { this.x = 1; super(); } } new F(); } catch (e) { console.log('this', e.name); }
class G extends C { constructor() { return {}; } }
console.log(new G() instanceof G, new G().m === undefined);
class H extends C { constructor() { super(); return { custom: true }; } }
console.log(new H().custom, new H() instanceof H);
class I extends C { constructor() { super(); } }
const i = new I();
console.log(i instanceof I, i.m(), Object.keys(i).length);
"#,
    ),
    (
        "d0-edge-class-super",
        r#"class Base {
  constructor(v) { this.v = v; }
  m() { return 'base:' + this.v; }
  static sm() { return 'sbase'; }
  get g() { return this.v * 2; }
}
class Sub extends Base {
  constructor(v) { super(v + 1); this.w = 1; }
  m() { return super.m() + ':' + this.w; }
  static sm() { return super.sm() + ':sub'; }
  get g() { return super.g + 1; }
}
const s = new Sub(4);
console.log(s instanceof Base, s instanceof Sub, s.v, s.w, s.m(), Sub.sm(), s.g);
class C { m() { return 'C'; } }
class D extends C { m() { return super.m() + 'D'; } }
const d = new D();
const m = D.prototype.m;
console.log(d.m());
try { class E extends C { constructor() {} } new E(); } catch (e) { console.log(e.name); }
class F extends C { constructor() { super(); } }
console.log(new F().m());
"#,
    ),
    (
        "d0-edge-dataview-edge",
        r#"const buf = new ArrayBuffer(8);
const dv = new DataView(buf);
dv.setInt16(0, -2);
console.log(dv.getInt16(0), dv.getUint16(0));
dv.setInt16(2, -2, true);
console.log(dv.getInt16(2), dv.getUint16(2));
dv.setUint32(4, 0x01020304);
console.log(dv.getUint8(4), dv.getUint8(7), dv.getUint32(4));
dv.setFloat32(0, 1.5);
console.log(dv.getFloat32(0));
dv.setFloat64(0, -0.25);
console.log(dv.getFloat64(0), Object.is(dv.getFloat64(0), -0.25));
const sub = new DataView(buf, 2, 4);
console.log(sub.byteOffset, sub.byteLength);
try { dv.getInt32(6); } catch (e) { console.log(e.name); }
try { new DataView(buf, 20); } catch (e) { console.log(e.name, e.message); }
try { new DataView({}); } catch (e) { console.log(e.name); }
console.log(ArrayBuffer.isView(dv), ArrayBuffer.isView(new Uint8Array(1)), ArrayBuffer.isView(buf));
"#,
    ),
    (
        "d0-edge-dataview-errors",
        r#"const buf = new ArrayBuffer(8);
const dv = new DataView(buf);
try { dv.getInt32(6); } catch (e) { console.log(e.name, e.message); }
try { dv.setInt32(9, 1); } catch (e) { console.log(e.name, e.message); }
try { new DataView(buf, 20); } catch (e) { console.log(e.name, e.message); }
try { new DataView(buf, -1); } catch (e) { console.log(e.name, e.message); }
try { new DataView(buf, 2, 20); } catch (e) { console.log(e.name, e.message); }
const bad = new DataView(buf, 4);
try { bad.getFloat64(1); } catch (e) { console.log(e.name, e.message); }
console.log(dv.byteOffset, dv.byteLength, bad.byteOffset, bad.byteLength);
"#,
    ),
    (
        "d0-edge-date-parse-edge",
        r#"console.log(new Date('2020-01-01T00:00:00+02:00').toISOString());
console.log(new Date('2020-01-01T00:00:00.123Z').getUTCMilliseconds());
console.log(new Date('2020-01-01').toISOString());
console.log(Date.parse('1970-01-01T00:00:00.000Z'), Date.parse('2020-01-01T00:00:00'));
console.log(new Date(Date.UTC(2020, 0)).toUTCString());
console.log(new Date(0).toUTCString(), new Date(NaN).toUTCString());
console.log(new Date(-1).getUTCMilliseconds(), new Date(-1).getUTCSeconds(), new Date(-1).toISOString());
console.log(new Date(Date.UTC(1969, 11, 31, 23, 59, 59, 999)).getTime());
"#,
    ),
    (
        "d0-edge-date-range-edge",
        r#"const max = 8.64e15;
console.log(new Date(max).getTime(), new Date(max).toISOString());
console.log(new Date(-max).toISOString());
console.log(new Date(max + 1).getTime(), String(new Date(max + 1)));
console.log(new Date(-max - 1).getTime(), String(new Date(-max - 1)));
console.log(new Date(1.9).getTime(), new Date(-1.9).getTime());
const d = new Date(Date.UTC(2020, 5, 1));
console.log(d.getTime(), d.valueOf(), +d === d.getTime());
try { new Date(NaN).toISOString(); } catch (e) { console.log(e.name); }
try { new Date(NaN).toJSON(); } catch (e) { console.log(e.name, String(e)); }
"#,
    ),
    (
        "d0-edge-date-setters-edge",
        r#"const d = new Date(Date.UTC(2020, 0, 1, 0, 0, 0, 0));
console.log(d.setUTCFullYear(2021), d.toISOString());
console.log(d.setUTCHours(25, 61, 61, 1001), d.toISOString());
console.log(d.setUTCDate(0), d.toISOString());
const t = new Date(Date.UTC(2020, 5, 15));
console.log(t.setUTCMonth(12), t.toISOString());
console.log(new Date(8.64e15 + 1).getTime(), new Date(8.64e15).toISOString());
console.log(Date.UTC(2000, 0) === new Date('2000-01-01T00:00:00.000Z').getTime());
"#,
    ),
    (
        "d0-edge-date-utc-edge",
        r#"const d = new Date(Date.UTC(2020, 1, 29, 12, 34, 56, 789));
console.log(d.toISOString());
console.log(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCDay(), d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds(), d.getUTCMilliseconds());
console.log(Date.UTC(1970, 0, 1), Date.UTC(2020, 13, 1), new Date(Date.UTC(2020, 13, 1)).getUTCMonth());
console.log(new Date(0).toISOString(), new Date(0).toJSON());
console.log(Date.parse('2020-02-29T12:34:56.789Z'), Date.parse('invalid'));
console.log(new Date('bad').toString(), new Date(NaN).getTime(), JSON.stringify({d: new Date(0)}), JSON.stringify({d: new Date(NaN)}));
console.log(new Date(Date.UTC(2021, 2, 1)).getUTCDay());
const s = new Date(Date.UTC(2020, 0, 31));
s.setUTCMonth(1);
console.log(s.toISOString());
"#,
    ),
    (
        "d0-edge-error-cause-edge",
        r#"const e = new Error('outer', { cause: { code: 42 } });
console.log(e.message, e.cause.code, 'cause' in e);
const e2 = new TypeError('bad');
console.log(e2.name, e2.message, String(e2), e2 instanceof Error, e2 instanceof TypeError);
const e3 = new Error();
console.log(String(e3), e3.message);
e3.name = 'Custom';
e3.message = '';
console.log(String(e3));
class MyErr extends Error { constructor(m) { super(m, { cause: 7 }); this.name = 'MyErr'; } }
const m = new MyErr('m');
console.log(m.name, m.message, m.cause, m instanceof Error, String(m));
console.log(Object.getOwnPropertyDescriptor(e2, 'message').enumerable, Object.getOwnPropertyDescriptor(e2, 'message').writable);
"#,
    ),
    (
        "d0-edge-error-subclass-edge",
        r#"class MyError extends TypeError {
  constructor(msg, opts) { super(msg, opts); this.name = 'MyError'; }
}
const e = new MyError('bad', { cause: 'root' });
console.log(e.name, e.message, e.cause, e instanceof MyError, e instanceof TypeError, e instanceof Error);
console.log(Object.getPrototypeOf(MyError) === TypeError, MyError.prototype.constructor === MyError);
console.log(String(e), e.stack.startsWith('MyError: bad'));
console.log(Error.prototype.toString.call({ name: 'N', message: 'M' }));
console.log(Error.prototype.toString.call({ name: '', message: 'M' }));
console.log(Error.prototype.toString.call({ name: 'N', message: '' }));
const opts = { get cause() { return 99; } };
console.log(new Error('x', opts).cause);
const ag = new AggregateError(new Set([1, 2]), 'set');
console.log(ag.errors.length, ag.errors[1]);
"#,
    ),
    (
        "d0-edge-generator-basic",
        r#"function* g() { yield 1; yield 2; return 3; }
const it = g();
console.log(JSON.stringify(it.next()), JSON.stringify(it.next()), JSON.stringify(it.next()), JSON.stringify(it.next()));
console.log([...g()].join(','));
for (const v of g()) console.log('v', v);
const it2 = g();
it2.next();
console.log('ret', JSON.stringify(it2.return(9)), JSON.stringify(it2.next()));
function* fin() { try { yield 1; yield 2; } finally { console.log('finally'); } }
const f = fin();
console.log(f.next().value, f.return(5).value, f.next().done);
function* del() { yield* [1, 2]; yield 3; }
console.log([...del()].join(','));
"#,
    ),
    (
        "d0-edge-generator-extra",
        r#"function* g() { yield 1; }
const it = g();
console.log(JSON.stringify(it.next()), JSON.stringify(it.return(5)), JSON.stringify(it.next()));
try { it.throw('x'); } catch (e) { console.log('done-throw', e); }
function* h() { try { yield 1; yield 2; } finally { yield 3; } }
const x = h();
console.log(JSON.stringify(x.next()), JSON.stringify(x.return(9)), JSON.stringify(x.next()));
function* dele() { const r = yield* [1, 2]; console.log('r', r); }
const d = dele();
console.log(d.next().value, d.next().value, JSON.stringify(d.next(7)));
function* withArgs(a) { yield arguments.length; yield this.v; }
console.log([...withArgs.call({ v: 8 }, 1, 2)].join(','));
async function* ag() { yield 1; return 2; }
(async () => {
  const a = ag();
  console.log(JSON.stringify(await a.next()), JSON.stringify(await a.next()));
  async function* err() { yield 1; throw new Error('boom'); }
  const e = err();
  console.log((await e.next()).value);
  try { await e.next(); } catch (x) { console.log(x.name, x.message); }
})();
"#,
    ),
    (
        "d0-edge-generator-throw",
        r#"function* g() { try { yield 1; } catch (e) { console.log('caught', e); yield 2; } finally { console.log('fin'); } }
const it = g();
console.log(it.next().value);
console.log(it.throw('x').value);
console.log(JSON.stringify(it.next()));
function* h() { yield 1; }
const h1 = h();
h1.next();
try { h1.throw('boom'); } catch (e) { console.log('threw', e); }
function* gn() { const x = yield 10; console.log('x', x); }
const n = gn();
n.next();
console.log(JSON.stringify(n.next(42)));
"#,
    ),
    (
        "d0-edge-json-edge-values",
        r#"console.log(JSON.stringify({ a: undefined, b: function(){}, c: Symbol('s'), d: 1 }));
console.log(JSON.stringify([undefined, function(){}, Symbol('s'), 1]));
console.log(JSON.stringify([NaN, Infinity, -Infinity, -0]));
console.log(JSON.stringify({ toJSON(k) { return { k, v: 1 }; } }));
console.log(JSON.stringify({ d: new Date(0) }));
console.log(JSON.stringify({ s: new String('x'), n: new Number(2), b: new Boolean(false) }));
console.log(JSON.stringify('a"b\\c\n\t'), JSON.stringify(null), JSON.stringify(undefined));
console.log(JSON.stringify({ ['a-b']: 1, ['']: 2 }));
try { JSON.stringify(1n); } catch (e) { console.log(e.name); }
const cyc = {}; cyc.self = cyc;
try { JSON.stringify(cyc); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-edge-json-hook-order",
        r#"const log = [];
const o = { get a() { log.push('get-a'); return 1; }, b: 2 };
console.log(JSON.stringify(o), log.join(','));
const r = JSON.stringify({ a: 1, b: 2 }, function (k, v) { log.push('r:' + k); return v; });
console.log(r, log.slice(1).join(','));
const replacer = [];
Object.defineProperty(replacer, '0', { get() { log.push('rep0'); return 'a'; }, enumerable: true });
console.log(JSON.stringify({ a: 1 }, replacer), log.filter(x => x.startsWith('rep')).join(','));
console.log(JSON.stringify({ a: [1, undefined] }, null, ' '));
console.log(JSON.stringify({ a: 1 }, null, new Number(2)));
console.log(JSON.stringify([1, [2, [3]]], null, 1));
console.log(JSON.stringify({ 'a b': 1, 'é': 2 }));
"#,
    ),
    (
        "d0-edge-json-parse-reviver",
        r#"const r = JSON.parse('{"a":1,"b":{"c":2},"d":3}', function (k, v) { if (k === 'd') return undefined; if (k === 'a') return v + 10; return v; });
console.log(JSON.stringify(r));
const seen = [];
JSON.parse('{"x":[1,2]}', function (k, v) { seen.push(k); return v; });
console.log(seen.join(','));
console.log(JSON.stringify(JSON.parse('[1,2,3]', (k, v) => typeof v === 'number' ? v * 2 : v)));
try { JSON.parse('{bad}'); } catch (e) { console.log(e.name); }
try { JSON.parse('undefined'); } catch (e) { console.log(e.name); }
console.log(JSON.parse('0', () => 9));
"#,
    ),
    (
        "d0-edge-json-replacer-array",
        r#"const o = { b: 1, a: 2, c: 3 };
console.log(JSON.stringify(o, ['a', 'b', 'x']));
console.log(JSON.stringify({ x: { b: 1, a: 2 }, a: 1 }, ['x', 'a', 'b']));
console.log(JSON.stringify([1, 2], ['0']));
console.log(JSON.stringify({ a: 1, b: 2 }, []));
console.log(JSON.stringify({ a: 1 }, [1, 'a', 'a']));
console.log(JSON.stringify({ 1: 'a', b: 2 }, ['b', 1]));
"#,
    ),
    (
        "d0-edge-json-replacer-fn",
        r#"const out = JSON.stringify({ a: 1, b: 2, c: { a: 3 } }, function (k, v) {
  if (k === 'b') return undefined;
  if (k === 'a' && typeof v === 'number') return v * 10;
  return v;
});
console.log(out);
const keys = [];
JSON.stringify({ x: 1, y: [2] }, function (k, v) { keys.push(k + ':' + (this === undefined ? 'u' : typeof this)); return v; });
console.log(keys.join(','));
console.log(JSON.stringify({ a: 1 }, function (k, v) { return k === '' ? undefined : v; }));
console.log(JSON.stringify({ a: 1 }, function (k, v) { return 5; }));
"#,
    ),
    (
        "d0-edge-json-space-edge",
        r#"console.log(JSON.stringify({ a: 1, b: [2, 3] }, null, 2));
console.log(JSON.stringify({ a: {} }, null, 2));
console.log(JSON.stringify({ a: [] }, null, 2));
console.log(JSON.stringify([1, 2], null, '**'));
console.log(JSON.stringify({ a: 1 }, null, 20).length);
console.log(JSON.stringify({ a: 1 }, null, 'abcdefghijklm'));
console.log(JSON.stringify({ a: 1 }, null, 0) === JSON.stringify({ a: 1 }));
console.log(JSON.stringify([], null, 2), JSON.stringify({}, null, 2));
"#,
    ),
    (
        "d0-edge-json-stringify-boxed",
        r#"console.log(JSON.stringify(new Number(7)), JSON.stringify(new Boolean(false)), JSON.stringify(new String('hi')));
console.log(JSON.stringify(new Date(0)), JSON.stringify(new Date(NaN)));
const obj = { toJSON(k) { return k === '' ? 'root' : 'nested'; } };
console.log(JSON.stringify(obj), JSON.stringify({ a: obj }));
const arr = [1]; arr.toJSON = function (k) { return [k, this.length]; };
console.log(JSON.stringify(arr));
const nested = { a: [1, { b: 2 }], c: undefined };
console.log(JSON.stringify(nested, null, '\t'));
console.log(JSON.stringify({ a: 1 }, (k, v) => typeof v === 'number' ? v + 1 : v));
"#,
    ),
    (
        "d0-edge-json-stringify-escape",
        r#"console.log(JSON.stringify('a\u0000b\u001fc'));
console.log(JSON.stringify('\u2028\u2029'));
console.log(JSON.stringify('😀'));
console.log(JSON.stringify('a/b'), JSON.stringify('</script>'));
console.log(JSON.stringify({ 0: 'a', 1: 'b' }, null, 1));
console.log(JSON.stringify({ a: [ { b: [1] } ] }, null, 1));
console.log(JSON.stringify({ a: 1 }, null, -1), JSON.stringify({ a: 1 }, null, 1.9));
console.log(JSON.stringify({ a: 1 }, null, 10).split('\n')[1]);
console.log(JSON.stringify({ a: 1 }, ['a', 'a']));
console.log(JSON.stringify(42), JSON.stringify(true), JSON.stringify(-0), JSON.stringify(''));
"#,
    ),
    (
        "d0-edge-microtask-extra",
        r#"const log = [];
async function f() { log.push('f1'); await null; log.push('f2'); }
log.push('s');
f();
Promise.resolve().then(() => log.push('p1'));
queueMicrotask(() => log.push('q1'));
log.push('e');
Promise.all([1, Promise.resolve(2)]).then((v) => log.push('all:' + v.join(',')));
Promise.race([Promise.resolve('r'), new Promise(() => {})]).then((v) => log.push('race:' + v));
Promise.resolve({ then(res) { log.push('thenable'); res(3); } }).then((v) => log.push('th:' + v));
setTimeout(() => console.log(log.join(',')), 0);
"#,
    ),
    (
        "d0-edge-microtask-order",
        r#"const log = [];
queueMicrotask(() => log.push('qm'));
Promise.resolve().then(() => log.push('p1')).then(() => log.push('p2'));
log.push('sync');
Promise.resolve().then(() => { log.push('p3'); queueMicrotask(() => log.push('qm2')); });
Promise.reject('r').catch(() => log.push('catch'));
Promise.resolve(1).then((v) => { log.push('v' + v); return v + 1; }).then((v) => log.push('v' + v));
setTimeout(() => console.log('T:' + log.join(',')), 0);
"#,
    ),
    (
        "d0-edge-obj-assign-spread",
        r#"const src = { get g() { return { v: 1 }; }, set s(v) { this.w = v; } };
const log = [];
const target = { set g(v) { log.push('setg'); } };
Object.assign(target, src);
console.log(log.join(','));
const o = Object.create({ inherited: 1 });
o.own = 2;
console.log(JSON.stringify({ ...o }), Object.keys({ ...o }).join(','));
const getter = { get x() { return { y: 3 }; } };
const sp = { ...getter };
console.log(sp.x === getter.x, JSON.stringify(sp));
const s = Symbol('k');
const src2 = { [s]: 5, a: 1 };
const c = { ...src2 };
console.log(c[s], Object.getOwnPropertySymbols(c).length);
const nonEnum = {};
Object.defineProperty(nonEnum, 'hidden', { value: 1, enumerable: false });
console.log(JSON.stringify({ ...nonEnum }));
console.log(JSON.stringify(Object.assign({ a: 1 }, null, undefined, { b: 2 })));
"#,
    ),
    (
        "d0-edge-obj-create-reflect",
        r#"const o = Object.create(null, { a: { value: 1, enumerable: true } });
console.log(Object.getPrototypeOf(o) === null, o.a, Object.keys(o).join(','));
console.log(Reflect.set({ a: 1 }, 'b', 2), Reflect.get({ a: 1 }, 'a'));
const r = {};
console.log(Reflect.apply(Math.max, null, [1, 5, 2]), Reflect.construct(Array, [1, 2]).length);
console.log(Reflect.has({ a: undefined }, 'a'), Reflect.deleteProperty({ a: 1 }, 'a'));
console.log(Reflect.ownKeys({ b: 1, 0: 2 }).join(','));
console.log(Reflect.getOwnPropertyDescriptor({ a: 1 }, 'a').value, Reflect.getPrototypeOf([]) === Array.prototype);
const p = {};
console.log(Reflect.defineProperty(p, 'x', { value: 1 }), Reflect.defineProperty(p, 'x', { value: 1, configurable: true }));
console.log(Reflect.isExtensible(p));
"#,
    ),
    (
        "d0-edge-obj-define-defaults",
        r#"const o = {};
Object.defineProperty(o, 'a', { value: 1 });
console.log(JSON.stringify(Object.getOwnPropertyDescriptor(o, 'a')));
console.log(Reflect.set(o, 'a', 2), o.a);
console.log(Object.keys(o).length, o.propertyIsEnumerable('a'));
Object.defineProperty(o, 'b', { value: 2, writable: true, enumerable: true, configurable: true });
o.b = 3;
console.log(o.b, JSON.stringify(Object.keys(o)));
try { Object.defineProperty(o, 'a', { value: 9 }); } catch (e) { console.log('redef', e.name); }
const d = Object.getOwnPropertyDescriptor([1, 2], 'length');
console.log(d.writable, d.enumerable, d.configurable);
const sd = Object.getOwnPropertyDescriptor('ab', '0');
console.log(sd.value, sd.writable, sd.enumerable, sd.configurable);
const td = Object.getOwnPropertyDescriptor(new Uint8Array([7]), '0');
console.log(td.value, td.writable, td.enumerable, td.configurable);
"#,
    ),
    (
        "d0-edge-obj-enumerable-edges",
        r#"const nonEnum = {};
Object.defineProperty(nonEnum, 'hidden', { value: 1, enumerable: false });
Object.defineProperty(nonEnum, 'shown', { value: 2, enumerable: true, configurable: true });
console.log(JSON.stringify({ ...nonEnum }), Object.keys({ ...nonEnum }).join(','));
console.log(JSON.stringify(Object.assign({}, nonEnum)));
console.log(JSON.stringify(Object.fromEntries([['a', 1], ['b', 2]])));
console.log(Object.hasOwn({ a: undefined }, 'a'), Object.hasOwn({}, 'a'));
const d = Object.getOwnPropertyDescriptors({ a: 1, get b() { return 2; } });
console.log(Object.keys(d).join(','), d.a.value, d.a.enumerable, typeof d.b.get);
const p = Object.create({ a: 1 }, { b: { value: 2, enumerable: true } });
console.log(JSON.stringify({ ...p }), JSON.stringify(Object.assign({}, p)));
"#,
    ),
    (
        "d0-edge-obj-freeze-seal",
        r#"const o = { a: 1, b: { c: 2 } };
Object.freeze(o);
console.log(Object.isFrozen(o), Object.isSealed(o), Object.isExtensible(o));
console.log(Reflect.set(o, 'a', 9), o.a);
console.log(Reflect.deleteProperty(o, 'b'), 'b' in o, Object.isFrozen(o.b));
const s = { x: 1 };
Object.seal(s);
s.x = 2;
console.log(Reflect.deleteProperty(s, 'x'), s.x, Object.isSealed(s), Object.isFrozen(s));
const p = { y: 1 };
Object.preventExtensions(p);
console.log(Reflect.set(p, 'z', 3), JSON.stringify(p), Object.isExtensible(p), Object.isSealed(p), Object.isFrozen(p));
const e = Object.freeze({});
console.log(Object.isFrozen(e), Object.isSealed([]), Object.isFrozen([1]));
"#,
    ),
    (
        "d0-edge-obj-key-order",
        r#"const o = { b: 1, 2: 'two', a: 2, 1: 'one', 0: 'zero' };
console.log(Object.keys(o).join(','));
console.log(Object.getOwnPropertyNames(o).join(','));
const s = Symbol('s');
o[s] = 3;
console.log(Object.keys(o).join(','), Object.getOwnPropertySymbols(o).length);
const a = [10, 20];
a.foo = 1;
console.log(Object.keys(a).join(','));
const num = Object.keys({ 10: 1, 2: 2, '-1': 3, '01': 4, '1.5': 5 });
console.log(num.join(','));
const o2 = { [s]: 1, z: 2 };
console.log(JSON.stringify(Reflect.ownKeys(o2)), Object.keys(o2).join(','));
"#,
    ),
    (
        "d0-edge-object-descriptor-extra",
        r#"const a = [1, 2];
Object.defineProperty(a, '0', { value: 9, writable: false, enumerable: true, configurable: false });
console.log(a[0], a.join(','));
const fn = function named(x, y) {};
console.log(fn.name, fn.length, Object.getOwnPropertyDescriptor(fn, 'name').configurable, Object.getOwnPropertyDescriptor(fn, 'length').writable);
const o = {};
Object.defineProperty(o, 'x', { get() { return this.y; }, set(v) { this.y = v; }, enumerable: true, configurable: true });
o.x = 5;
console.log(o.x, o.y, JSON.stringify(o));
const d = Object.getOwnPropertyDescriptor(o, 'x');
console.log(typeof d.get, typeof d.set, d.enumerable, d.configurable);
console.log(Object.getOwnPropertyNames(fn).join(','));
const e = Object.create({ inherited: 1 }, { own: { value: 2, enumerable: true } });
console.log(Object.entries(e).map(([k, v]) => k + '=' + v).join(','));
console.log(Object.values({ a: 1, 0: 2, b: 3 }).join(','));
"#,
    ),
    (
        "d0-edge-proxy-basic",
        r#"const log = [];
const target = { a: 1, b: 2 };
const p = new Proxy(target, {
  get(t, k, r) { log.push('get:' + String(k)); return Reflect.get(t, k, r); },
  set(t, k, v, r) { log.push('set:' + String(k)); return Reflect.set(t, k, v, r); },
  has(t, k) { log.push('has:' + String(k)); return k in t; },
  deleteProperty(t, k) { log.push('del:' + String(k)); return delete t[k]; },
});
console.log(p.a);
p.c = 3;
console.log('b' in p, delete p.b, target.c, target.b);
console.log(log.join(','));
console.log(Object.keys(p).join(','));
const r = Proxy.revocable({ x: 1 }, {});
r.revoke();
try { console.log(r.proxy.x); } catch (e) { console.log(e.name); }
try { Object.keys(r.proxy); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-edge-proxy-construct-apply",
        r#"function F(x) { this.x = x; }
const C = new Proxy(F, { construct(t, args, nt) { return { made: args[0], nt: nt === C }; } });
console.log(JSON.stringify(new C(7)));
const f = (a, b) => a + b;
const P = new Proxy(f, { apply(t, thisArg, args) { return t.apply(thisArg, args) * 2; } });
console.log(P(2, 3), P.call(null, 1, 1));
const p = new Proxy(function(){}, { get(t, k) { if (k === 'prototype') return { z: 9 }; return Reflect.get(t, k); } });
console.log(new p().z);
class A { constructor(v) { this.v = v; } m() { return this.v; } }
const PA = new Proxy(A, { construct(t, args, nt) { args[0] *= 2; return Reflect.construct(t, args, nt); } });
console.log(new PA(5).m());
"#,
    ),
    (
        "d0-edge-proxy-invariant-extra",
        r#"const p = new Proxy({}, { isExtensible() { return true; } });
try { Object.isExtensible(p); } catch (e) { console.log('isext', e.name); }
const pe = new Proxy(Object.preventExtensions({}), { isExtensible() { return false; } });
console.log(Object.isExtensible(pe));
const pg = new Proxy({}, { getPrototypeOf() { return {}; } });
try { Object.getPrototypeOf(pg); } catch (e) { console.log('proto', e.name); }
const ps = new Proxy({}, { set() { return false; } });
console.log(Reflect.set(ps, 'a', 1));
const pd = new Proxy({ a: 1 }, { deleteProperty() { return false; } });
console.log(Reflect.deleteProperty(pd, 'a'), 'a' in pd);
const f = new Proxy(function (x) { return x + 1; }, { apply(t, th, args) { return t.apply(th, args) * 10; } });
console.log(f(4), typeof f);
const c = new Proxy(function () {}, { construct() { return undefined; } });
try { new c(); } catch (e) { console.log('ctorundef', e.name); }
"#,
    ),
    (
        "d0-edge-proxy-invariants",
        r#"const t = {};
Object.defineProperty(t, 'a', { value: 1, configurable: false, enumerable: true });
const p = new Proxy(t, { getOwnPropertyDescriptor() { return undefined; } });
try { Object.getOwnPropertyDescriptor(p, 'a'); } catch (e) { console.log('desc', e.name); }
const p2 = new Proxy(Object.preventExtensions({ a: 1 }), { ownKeys() { return []; } });
try { Object.getOwnPropertyNames(p2); } catch (e) { console.log('keys', e.name); }
const p3 = new Proxy({}, { ownKeys() { return ['a']; }, getOwnPropertyDescriptor() { return { value: 1, configurable: false, enumerable: true }; } });
try { console.log(Object.keys(p3).join(',')); } catch (e) { console.log('ext', e.name); }
const p4 = new Proxy({ a: 1 }, { get() { return 5; } });
console.log(p4.a, p4.missing);
const p5 = new Proxy([1, 2], { get(t, k, r) { return k === 'length' ? 2 : Reflect.get(t, k, r); } });
try { console.log(p5.length); } catch (e) { console.log(e.name); }
const p6 = new Proxy({}, { has() { return true; } });
console.log('toString' in p6, 'x' in p6);
"#,
    ),
    (
        "d0-edge-proxy-ownkeys-invariants",
        r#"const t1 = Object.preventExtensions({ a: 1 });
try { Object.getOwnPropertyNames(new Proxy(t1, { ownKeys() { return ['a', 'b']; } })); } catch (e) { console.log('extra', e.name); }
try { Object.getOwnPropertyNames(new Proxy({}, { ownKeys() { return ['a', 'a']; } })); } catch (e) { console.log('dup', e.name); }
const t2 = { a: 1 };
Object.defineProperty(t2, 'h', { value: 1, enumerable: false, configurable: false });
try { Object.getOwnPropertyNames(new Proxy(t2, { ownKeys() { return ['a']; } })); } catch (e) { console.log('missing', e.name); }
const p3 = new Proxy({}, { ownKeys() { return ['a']; }, getOwnPropertyDescriptor() { return { value: 1, configurable: false, enumerable: true }; } });
try { Object.keys(p3); } catch (e) { console.log('ext', e.name); }
const t4 = {};
Object.defineProperty(t4, 'a', { value: 1, configurable: false, enumerable: true });
try { Object.getOwnPropertyDescriptor(new Proxy(t4, { getOwnPropertyDescriptor() { return { value: 2, configurable: false, enumerable: true }; } }), 'a'); } catch (e) { console.log('const', e.name); }
try { console.log('has', new Proxy(t4, { has() { return false; } }).hasOwnProperty('a')); } catch (e) { console.log('has', e.name); }
"#,
    ),
    (
        "d0-edge-regexp-edge-more",
        r#"const r = /a*/g;
console.log(r.exec('aa').index, r.lastIndex, r.exec('aa').index, r.lastIndex);
console.log('a1b2c'.replace(/([a-z])(\d)/g, '$2$1'));
const m = /(?<y>\d{4})-(?<m>\d{2})/.exec('2026-12');
console.log(m.groups.y, m.groups.m, m.indices && m.indices.groups.y.join(':'));
console.log(/[\p{ASCII}&&\p{Letter}]/v.test('a'), /[\p{ASCII}--\p{Letter}]/v.test('1'));
console.log(/[\q{abc|def}]/v.test('def'));
console.log('😀a'.match(/./gu).length, '😀a'.match(/./g).length);
console.log(/(?<x>a)\k<x>/.test('aa'), /(a)\1/.test('aa'));
console.log('abc'.search(/b/), 'abc'.search(/z/));
console.log([...'a1b2'.matchAll(/(\d)/g)].map(m => m[1]).join(','));
"#,
    ),
    (
        "d0-edge-regexp-lookaround-groups",
        r#"console.log(/(?<=a)b/.exec('ab')[0], /(?<!a)b/.test('cb'));
console.log(/a(?<x>b)/.exec('ab').groups.x);
console.log([...('a1b2'.matchAll(/\d/g))].map((m) => m.index).join(','));
const r = /(?<=\p{Letter})\d+/u;
console.log(r.exec('x12')[0]);
console.log(/(a)|(b)/.exec('b')[1], /(a)|(b)/.exec('b').length);
console.log(/[\u{1F600}-\u{1F64F}]/u.test('😃'));
console.log(new RegExp('a', 'iu').test('A'), new RegExp('a', 'v').flags);
"#,
    ),
    (
        "d0-edge-regexp-modifiers-flags",
        r#"console.log(/(?i:ABC)/.test('abc'));
console.log(/ABC/i.test('abc'), /ABC/.test('abc'));
try { new RegExp('(?i-i:a)').test('a'); } catch (e) { console.log('dupflag', e.name); }
const r = /(?<word>\w+)-(\d+)/d;
const m = r.exec('abc-123');
console.log(m[1], m[2], m.groups.word, m.indices[1].join(':'));
const g = /a/g;
console.log(g.test('aba'), g.lastIndex, g.test('aba'), g.lastIndex, g.test('aba'), g.lastIndex);
console.log('a1b2'.replace(/\d/g, (m) => '[' + m + ']'));
console.log('x'.replaceAll('x', 'y'), 'a-b-c'.split(/(-)/).join('|'));
console.log(/a(y)?b/.exec('ab')[1], /a(y)?b/.exec('ab').length);
"#,
    ),
    (
        "d0-edge-regexp-replace-edge",
        r#"console.log('abc'.replace(/b/, '[$&]'), 'abc'.replace(/(b)/, '[$1]'));
console.log('abc'.replace(/b/, '$`'), 'abc'.replace(/b/, "$'"));
console.log('aa'.replaceAll('a', '$$'), 'abc'.replace(/(b)/g, '<$1>'));
console.log('a1b2c3'.replace(/\d/g, (m, off) => '[' + m + '@' + off + ']'));
console.log('abc'.replace('b', (m, off) => off), 'abc'.replaceAll('b', (m, off) => off));
console.log('x'.split(/(x)?/).join('|'));
console.log('a,b,c'.split(/,/, 2).join('|'), 'abc'.split('').join('.'));
console.log('aba'.match(/a/g).join(','), 'aba'.match(/a/).index);
console.log('ab'.matchAll(/(?<c>.)/g).next().value.groups.c);
"#,
    ),
    (
        "d0-edge-regexp-source-flags",
        r#"const r = /abc/gim;
console.log(r.source, r.flags);
console.log(new RegExp('a/b').source, new RegExp('/').source, new RegExp('').source);
console.log(new RegExp('a', 'dgimsy').flags);
try { new RegExp('a', 'dgimsuvy'); } catch (e) { console.log('both', e.name); }
console.log(/a/.dotAll, /a/s.dotAll, /a/y.sticky, /a/gi.flags);
console.log(/a/gi.global, /a/i.ignoreCase, /a/m.multiline);
console.log(String(/ab/gi));
console.log(/a/uy.test('a'));
console.log(/^./m.test('x\ny'));
try { new RegExp('(', 'u'); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-edge-regexp-u-v",
        r#"console.log(/./u.test('\u{1F600}'), /^.$/u.test('\u{1F600}'), /^.$/.test('\u{1F600}'));
console.log(/\u{1F600}/u.test('😀'), /\p{Letter}/u.test('A'), /\p{Letter}/u.test('1'));
console.log('a'.codePointAt(0), [...'a😀'].length);
console.log(/[\p{ASCII}]+/u.test('abc'));
console.log(/\p{Script=Greek}/u.test('α'), /\p{Script=Greek}/u.test('a'));
try { new RegExp('a', 'uv'); } catch (e) { console.log('uv', e.name); }
console.log(/a/v.test('a'));
console.log(/[\p{ASCII}--[a-z]]/v.test('A'), /[\p{ASCII}--[a-z]]/v.test('a'));
console.log(/[\q{ab|cd}]/v.test('cd'));
console.log(new RegExp('[\\p{ASCII}&&\\p{Letter}]', 'v').test('a'));
"#,
    ),
    (
        "d0-edge-typedarray-bigint",
        r#"const b = new BigInt64Array([1n, -2n, 3n]);
console.log(b.length, b[0], b[1], b.toString());
b[0] = 10n;
console.log(b.join(','));
console.log(BigInt64Array.BYTES_PER_ELEMENT, BigUint64Array.BYTES_PER_ELEMENT);
console.log(new Uint8ClampedArray([-5, 300, 1.5]).join(','));
const u = new Uint8Array([1, 2, 3]);
console.log(typeof u.map, u.every((x) => x > 0), u.reduce((a, x) => a + x, 0));
console.log(u.filter((x) => x > 1).join(','), u.findIndex((x) => x === 2));
console.log(ArrayBuffer.isView(b), b.byteLength);
"#,
    ),
    (
        "d0-edge-typedarray-buffer-edge",
        r#"const ab = new ArrayBuffer(4);
const u8 = new Uint8Array(ab);
u8.set([1, 2, 3, 4]);
const sub = u8.subarray(1, 3);
sub[0] = 9;
console.log(u8.join(','), sub.join(','), sub.buffer === ab);
const sl = u8.slice(1, 3);
sl[0] = 7;
console.log(u8.join(','), sl.join(','));
const view = new Uint16Array(ab, 2);
console.log(view.length, view[0]);
const conv = new Uint8Array(new Uint16Array([256, 300, 5]));
console.log(conv.join(','));
console.log(ab.slice(1, 3).byteLength, new Uint8Array(ab.slice(1,3)).join(','));
"#,
    ),
    (
        "d0-edge-typedarray-edge",
        r#"const u = new Uint8Array([1, 255, 256, -1]);
console.log(u.join(','), u.length, u.byteLength);
console.log(new Uint8Array(3).join(','), new Uint8Array({length: 2}).join(','));
const b = new Uint8Array([1,2,3,4,5]);
console.log(b.subarray(1, 4).join(','), b.subarray(-2).join(','), b.slice(1, 3).join(','));
console.log(b.copyWithin(0, 3).join(','));
b.fill(9, 1, 3);
console.log(b.join(','));
const c = new Uint8Array(5);
c.set([1,2], 2);
c.set(new Uint8Array([7,8]), 0);
console.log(c.join(','));
try { c.set([1], 10); } catch (e) { console.log(e.name); }
console.log(Uint8Array.from([258, 2]).join(','), Uint8Array.of(1, 2).join(','));
const i = new Int32Array([5, -1]);
console.log(i.join(','), i.byteLength, i.BYTES_PER_ELEMENT);
console.log(new Uint8Array(new ArrayBuffer(4)).byteLength);
"#,
    ),
    (
        "d0-edge-object-literal-super",
        r#"const base = { greet() { return 'base'; }, get v() { return 1; }, set v(x) { this._v = x; } };
const o = { __proto__: base, greet() { return super.greet() + '+o'; }, get v() { return super.v + 1; }, set v(x) { super.v = x; this._s = x; } };
console.log(o.greet(), o.v);
o.v = 10;
console.log(o._s, o._v, o.v);
const o2 = { __proto__: base, ['gr' + 'eet']() { return 'c:' + super.greet(); } };
console.log(o2.greet());
const o3 = { __proto__: base, f() { const g = () => super.greet(); return g(); } };
console.log(o3.f());
const unbound = o.greet;
try { console.log(unbound()); } catch (e) { console.log('unbound', e.name); }
const home = { __proto__: base, m() { return super.greet(); } };
console.log(Object.create(home).m(), Object.getPrototypeOf(home) === base);
const withProto = { __proto__: base, data: 1, m() { return super.greet() + this.data; } };
console.log(withProto.m());
const comp = { __proto__: base, m() { return super['greet'](); } };
console.log(comp.m());
"#,
    ),
    (
        "d0-edge-string-normalize",
        r#"const s = 'e\u0301';
console.log(s.normalize(), s.normalize('NFC'), s.normalize('NFD').length, s.length);
console.log(s.normalize('NFD') === s, s.normalize('NFC') === '\u00e9');
console.log('\ufb01'.normalize('NFKC'), '\ufb01'.normalize('NFKD').length);
console.log('①'.normalize('NFKC'), '①'.normalize('NFKD').length);
console.log(String.prototype.normalize.call(123), String.prototype.normalize.call('abc'));
try { 'a'.normalize('X'); } catch (e) { console.log(e.name); }
try { 'a'.normalize('nfc'); } catch (e) { console.log(e.name); }
console.log('a'.normalize() === 'a', 'a'.normalize(undefined) === 'a');
try { 'a'.normalize(null); } catch (e) { console.log('null', e.name); }
console.log('Å'.normalize('NFD').codePointAt(0).toString(16), 'Å'.normalize('NFD').length);
console.log('\u1E9B\u0323'.normalize('NFC').length, '\u1E9B\u0323'.normalize('NFKD').length, '\u1E9B\u0323'.normalize('NFC').codePointAt(0).toString(16));
console.log(typeof String.prototype.normalize, String.prototype.normalize.length);
"#,
    ),
    (
        "d0-edge-regexp-symbol-methods",
        r#"console.log(/a/g[Symbol.match]('xay').join(','), /a/[Symbol.search]('xay'), /a/g[Symbol.replace]('aaa', 'b'));
console.log([.../a/g[Symbol.matchAll]('aba')].length);
const g = /a/g;
console.log(g[Symbol.replace]('xay', 'Z'), g.lastIndex);
console.log(/a/g[Symbol.split]('bab', 2).join('|'));
console.log(typeof RegExp.prototype[Symbol.replace], typeof RegExp.prototype[Symbol.match], typeof RegExp.prototype[Symbol.search], typeof RegExp.prototype[Symbol.split], typeof RegExp.prototype[Symbol.matchAll]);
console.log(RegExp.prototype[Symbol.replace].name, RegExp.prototype[Symbol.replace].length, RegExp.prototype[Symbol.match].length, RegExp.prototype[Symbol.split].length);
const custom = { [Symbol.replace](s, repl) { return 'R:' + s + ':' + repl; } };
console.log('abc'.replace(custom, 'x'));
const cm = { [Symbol.match](s) { return 'M:' + s; } };
console.log('abc'.match(cm));
const cs = { [Symbol.search](s) { return 42; } };
console.log('abc'.search(cs));
const cspl = { [Symbol.split](s, lim) { return ['S', s, lim]; } };
console.log('abc'.split(cspl, 2).join('|'));
const cma = { [Symbol.matchAll](s) { return ['MA', s]; } };
console.log([...('abc'.matchAll(cma))].join('|'));
"#,
    ),
    (
        "d0-edge-regexp-invalid-literal",
        r#"try { eval('/(/'); } catch (e) { console.log('lit', e.name, e instanceof SyntaxError); }
try { eval('/(/u'); } catch (e) { console.log('lit2', e.name); }
try { eval('/a/gg'); } catch (e) { console.log('flags', e.name); }
try { new RegExp('('); } catch (e) { console.log('ctor', e.name, e instanceof SyntaxError); }
try { new RegExp('a', 'gg'); } catch (e) { console.log('dup', e.name); }
try { new RegExp('[', 'u'); } catch (e) { console.log('open', e.name); }
try { new Function('return /(?<a>x)(?<a>y)/'); } catch (e) { console.log('dupnamed', e.name); }
try { eval('/[z-a]/'); } catch (e) { console.log('range', e.name); }
try { eval('/a/uv'); } catch (e) { console.log('uv', e.name); }
console.log(/a/g.flags);
function f() { return /a/; }
console.log(f().test('a'));
"#,
    ),
    (
        "d0-edge-json-rawjson",
        r#"const r = JSON.rawJSON('123');
console.log(JSON.stringify({a: r, b: [r], c: 1}));
console.log(JSON.isRawJSON(r), JSON.isRawJSON({}), JSON.isRawJSON(null), 'rawJSON' in r, Object.keys(r).length, JSON.stringify(r));
console.log(Object.isFrozen(r), r.rawJSON);
const d = Object.getOwnPropertyDescriptor(r, 'rawJSON');
console.log(d.writable, d.enumerable, d.configurable);
try { JSON.rawJSON(' 1'); } catch (e) { console.log(e.name); }
try { JSON.rawJSON({}); } catch (e) { console.log(e.name); }
try { JSON.rawJSON('{}'); } catch (e) { console.log(e.name); }
console.log(JSON.rawJSON('true').rawJSON, JSON.stringify({x: JSON.rawJSON('"a"')}));
console.log(JSON.stringify({a: 1, b: JSON.rawJSON('2')}, null, 2));
"#,
    ),
    (
        "d0-edge-json-reviver-context",
        r#"const log = [];
JSON.parse('{"a":1,"b":[2,"x"]}', function (k, v, ctx) { log.push(k + ':' + Object.keys(ctx).join('+') + ':' + (ctx && ctx.source)); return v; });
console.log(log.join('|'));
const ctxs = [];
JSON.parse('[true,null,"q"]', function (k, v, ctx) { ctxs.push([k, Object.keys(ctx).length, ctx && ctx.source]); return v; });
console.log(JSON.stringify(ctxs));
"#,
    ),
    (
        "d0-edge-date-extended-years",
        r#"console.log(new Date(Date.UTC(275760, 8, 13)).toISOString());
const d = new Date(Date.UTC(2024, 1, 29));
console.log(d.toISOString(), d.toUTCString(), d.getUTCDate());
console.log(new Date(8.64e15).toISOString(), new Date(8.64e15 + 1).getTime());
console.log(new Date(-8.64e15).toISOString());
console.log(Date.parse('+010000-01-01T00:00:00.000Z'));
console.log(Date.parse('-000001-01-01T00:00:00.000Z'));
console.log(Date.parse('+275760-09-13T00:00:00.000Z'), Date.parse('+275760-09-14T00:00:00.000Z'));
console.log(new Date(Date.parse('+010000-06-15T12:30:00.000Z')).toISOString());
"#,
    ),
    (
        "d0-edge-es2025-iterator-helpers",
        r#"const it = [1,2,3,4,5].values().map(x=>x*2).filter(x=>x>4).take(2);
console.log([...it].join(','));
console.log(Iterator.from('abc').toArray().join('|'));
console.log([1,2,3].values().flatMap(x=>[x,x]).reduce((a,b)=>a+b,0));
const ih = Iterator.from([1,2,3,4,5,6]);
console.log(ih.drop(2).take(2).toArray().join(','));
console.log(Iterator.from([1,2,3]).some(x=>x>2), Iterator.from([1,2,3]).every(x=>x>0), Iterator.from([1,2,3]).find(x=>x>1));
let sum = 0; Iterator.from([1,2,3]).forEach(x=>sum+=x); console.log(sum);
console.log(Iterator.from([1,2,3]).reduce((a,b)=>a+b));
console.log([...Iterator.from({ [Symbol.iterator]() { let i=0; return { next(){ return i<3 ? {value:i++,done:false} : {value:undefined,done:true}; } }; } })].join(','));
"#,
    ),
    (
        "d0-edge-es2025-set-groupby",
        r#"const a = new Set([1,2,3]), b = new Set([2,3,4]);
console.log([...a.union(b)].join(','), [...a.intersection(b)].join(','), [...a.difference(b)].join(','), [...a.symmetricDifference(b)].join(','));
console.log(a.isSubsetOf(new Set([1,2,3,4])), a.isSupersetOf(new Set([1,2])), a.isDisjointFrom(new Set([9])));
const g = Object.groupBy([1,2,3,4], x => x % 2 ? 'odd' : 'even');
console.log(Object.keys(g).join(','), g.odd.join(','), g.even.join(','), Object.getPrototypeOf(g) === null);
const mg = Map.groupBy([1,2,3], x => x % 2);
console.log(mg.get(1).join(','), mg.get(0).join(','));
const g2 = Object.groupBy(['a','bb','c'], s => s.length);
console.log(g2[1].join('|'), g2[2].join('|'));
"#,
    ),
    (
        "d0-edge-es2025-array-typedarray",
        r#"const u = new Uint8Array([3,1,2]);
console.log(u.toSorted().join(','), u.toReversed().join(','), u.with(1, 9).join(','), u.toLocaleString());
console.log(new Uint8Array([1,2,3,4]).subarray(1,3).toReversed().join(','));
console.log(Uint8Array.fromBase64('AQID').join(','), new Uint8Array([1,2,3]).toBase64(), new Uint8Array([1,2,3]).toHex());
const f = new Float16Array([1.5, 65504, 1e5, -0]);
console.log(f.length, f[0], f[1], f[2], Object.is(f[3], -0));
console.log(f.byteLength, Float16Array.BYTES_PER_ELEMENT, f.join(','));
console.log(new Float16Array([NaN, Infinity]).buffer.byteLength);
console.log(Math.f16round(1.1), Math.f16round(65520));
console.log([3,1,2].toSorted().join(','), [3,1,2].toSorted((a,b)=>a-b).join(','), [1,2,3].toReversed().join(','), [1,2,3].with(-1, 9).join(','), [1,2,3].toSpliced(1, 1).join(','));
"#,
    ),
    (
        "d0-edge-es2025-promise-async",
        r#"const { promise, resolve } = Promise.withResolvers();
resolve(42);
Promise.try(() => 7).then(v => console.log('try', v));
Promise.try(() => { throw new RangeError('x'); }).catch(e => console.log('tryerr', e.name));
(async () => {
  console.log('wres', await promise);
  const a = await Array.fromAsync([Promise.resolve(1), 2]);
  console.log('afa', a.join(','));
  const r = await Array.fromAsync(new Set([3, 4]));
  console.log('afa2', r.join(','));
})();
console.log('sync');
"#,
    ),
    (
        "d0-edge-es2025-proxy-class-gen",
        r#"const target = { a: 1 };
const p = new Proxy(target, { get(t, k, r) { return k === 'b' ? 2 : Reflect.get(t, k, r); }, has(t, k) { return k === 'c' || Reflect.has(t, k); }, deleteProperty(t, k) { return k === 'a' ? false : Reflect.deleteProperty(t, k); } });
console.log(p.a, p.b, 'c' in p, 'a' in p);
console.log(Reflect.deleteProperty(p, 'a'), target.a);
const { proxy, revoke } = Proxy.revocable(function(){}, {});
revoke();
try { proxy(); } catch (e) { console.log(e.name); }
class A { static x = 1; #p = 2; getP() { return this.#p; } static { this.y = this.x + 1; } }
console.log(A.x, A.y, new A().getP());
class P { #x = 1; getX() { return this.#x; } }
const pp = new Proxy(new P(), {});
try { console.log(pp.getX()); } catch (e) { console.log('proxied', e.name); }
const gx = new P().getX;
try { gx.call({}); } catch (e) { console.log('brand', e.name); }
function* g() { const x = yield 1; return x + 1; }
const it = g();
console.log(JSON.stringify(it.next()), JSON.stringify(it.next(41)));
function* h() { try { yield 1; } finally { console.log('gfin'); } }
const hi = h(); hi.next();
console.log(JSON.stringify(hi.return(7)));
"#,
    ),
    (
        "d0-edge-es2025-regexp-more",
        r#"const r = /(?<x>a)|(?<x>b)/;
console.log(r.exec('a').groups.x, r.exec('b').groups.x);
console.log(/[\q{ab|c}&&\q{ab|d}]/v.test('ab'), /[[a-z]--[aeiou]]/v.test('b'));
console.log(RegExp.escape('a.b*c'), RegExp.escape('a b'), RegExp.escape('\n'), RegExp.escape('#'));
console.log(new RegExp(RegExp.escape('a+b')).test('a+b'));
const named = 'a1b2'.matchAll(/(?<d>\d)/g);
console.log([...named].map(m => m.groups.d).join(','));
console.log('abc'.replace(/(?<x>b)/, '[$<x>]'));
"#,
    ),
    (
        "d0-edge-error-iserror",
        r#"class MyError extends Error {}
const e = new MyError('x');
console.log(Error.isError(e), Error.isError(new Error('y')), Error.isError({ name: 'Error' }), Error.isError('x'), Error.isError(null));
console.log(Error.isError(new Proxy(new Error('z'), {})));
const x = new Error('m', { cause: 5 });
console.log(x.cause, Object.getOwnPropertyDescriptor(x, 'cause').enumerable);
"#,
    ),
    (
        "d0-edge-fromasync-sync-order",
        r#"const log = [];
const p = Array.fromAsync([1, Promise.resolve(2), 3], x => { log.push('m' + x); return x * 2; });
log.push('sync');
Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3'));
p.then(a => { log.push('done:' + a.join(',')); console.log(log.join('|')); });
"#,
    ),
    (
        "d0-edge-fromasync-asynciter-order",
        r#"const log = [];
const src = { [Symbol.asyncIterator]() { let i = 0; return { next() { log.push('n' + (++i)); return Promise.resolve(i <= 2 ? { value: i, done: false } : { done: true }); } }; } };
const q = Array.fromAsync(src, x => { log.push('m' + x); return x; });
log.push('sync');
Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2'));
q.then(a => { log.push('done:' + a.join(',')); console.log(log.join('|')); });
"#,
    ),
    (
        "d0-edge-json-reviver-source-raw",
        r#"const rows = [];
JSON.parse(' {"a":1e2,"b":0.10,"c":"x\\n","d":true,"e":null,"f":[1E+2,-0,1.0,{}]} ', function (k, v, ctx) {
  rows.push([k, typeof v, ctx && ctx.source, ctx && Object.keys(ctx).join(',')].join(':'));
  return v;
});
console.log(rows.join('|'));
let root;
JSON.parse('1e400', function (k, v, ctx) { root = [k, v, ctx.source, Object.getPrototypeOf(ctx) === Object.prototype || Object.getPrototypeOf(ctx) === null]; return v; });
console.log(root[0], root[1], root[2], root[3]);
const c = [];
JSON.parse('[true,null,"q"]', function (k, v, ctx) { c.push(k + '=' + ctx.source); return v; });
console.log(c.join(','));
"#,
    ),
    (
        "d0-edge-esm-strict-harness",
        r#"const o = Object.freeze({ x: 1 });
try { o.x = 2; console.log('no'); } catch (e) { console.log(e.name); }
function thisVal() { return this; }
console.log(thisVal() === undefined);
try { undeclaredWrite = 1; console.log('no'); } catch (e) { console.log(e.name); }
const a = Object.seal([1]);
try { a.push(2); } catch (e) { console.log('arr', e.name); }
console.log(typeof this);
"#,
    ),
    (
        "d0-edge-iterator-helper-edges",
        r#"const src = { [Symbol.iterator]() { let i = 0; return { next() { return { value: i++, done: false }; }, return() { console.log('closed'); return { done: true }; } }; } };
console.log(Iterator.from(src).take(0).toArray().length);
let closed = 0;
const s2 = { [Symbol.iterator]() { let i = 0; return { next() { return { value: i++, done: false }; }, return() { closed++; return { done: true }; } }; } };
try { Iterator.from(s2).map(x => { if (x === 2) throw new Error('boom'); return x; }).toArray(); } catch (e) { console.log(e.message, closed); }
try { Iterator.from([]).reduce((a, b) => a + b); } catch (e) { console.log('emptyred', e.name); }
console.log(Iterator.from([1,2,3,4]).take(3).toArray().join(','));
console.log(Iterator.from('ab').toArray().join('|'));
console.log([1,2,3].values().find(x => x > 1), [1,2,3].values().some(x => x === 2), [1,2,3].values().every(x => x > 0));
console.log(typeof Iterator.from([].values()).return, typeof Iterator.from([].values())[Symbol.iterator]);
"#,
    ),
    (
        "d0-edge-set-map-corners",
        r#"const m = new Map([[1, 'a'], [2, 'b']]);
const seen = [];
for (const [v, k] of m) { seen.push(k + ':' + v); if (k === 2) m.delete(1); }
console.log(seen.join(','), m.size, m.get(1));
const s = new Set([3,1,2]);
console.log([...s].join(','), s.has(2), s.delete(2), s.size);
console.log(new Set([1,2,3]).union(new Set([3,4])).size, [...new Set([1,2,3]).intersection(new Set([2,3,4]))].join(','));
console.log([...new Set([1,2,3]).difference(new Set([2]))].join(','), [...new Set([1,2]).symmetricDifference(new Set([2,3]))].join(','));
console.log(new Set([1,2]).isSubsetOf(new Set([1,2,3])), new Set([1,2]).isSupersetOf(new Set([1])), new Set([1]).isDisjointFrom(new Set([2])));
try { new Set([1]).union({ size: 1, has() { return true; }, keys() { return [][Symbol.iterator](); } }); } catch (e) { console.log('sl', e.name); }
const s2 = new Set(); s2.add(NaN); s2.add(NaN); s2.add(-0); console.log(s2.size, s2.has(0), s2.has(NaN));
const g = Object.groupBy([1,2,3,4], x => x % 2 ? 'odd' : 'even');
console.log(Object.keys(g).join(','), g.odd.join(','), g.even.join(','), Object.getPrototypeOf(g) === null);
"#,
    ),
    (
        "d0-edge-date-corners",
        r#"console.log(new Date('2024-02-29T23:59:59.123Z').toISOString());
console.log(Date.parse('2024-02-29T23:59:59.123+02:00'));
console.log(new Date(Date.UTC(99, 0, 1)).toISOString(), Date.UTC(99, 0, 1) === new Date(Date.UTC(99, 0, 1)).getTime());
console.log(new Date(0).toJSON(), new Date(NaN).toJSON());
console.log(new Date(2024, 0, 31).getMonth(), new Date(2024, 1, 29).getUTCDate());
const d = new Date(0); d.setUTCFullYear(-1); console.log(d.toISOString());
const d2 = new Date(0); d2.setUTCMonth(12); console.log(d2.getUTCFullYear(), d2.getUTCMonth());
console.log(new Date('2024-01-01').getTime() === Date.UTC(2024,0,1));
console.log(new Date(8.64e15).toISOString().length > 0, new Date(8.64e15 + 1).getTime());
console.log(new Date(0).toISOString(), new Date(0).getTime() + 1);
"#,
    ),
    (
        "d0-edge-error-corners",
        r#"const e = new Error('m', { cause: 42 });
console.log(e.cause, 'cause' in e, Object.keys(e).length, Object.getOwnPropertyDescriptor(e, 'cause').enumerable);
const e2 = new Error('m', { cause: undefined });
console.log('cause' in e2, Object.getOwnPropertyDescriptor(e2, 'cause') === undefined);
const a = new AggregateError([new Error('a'), 2], 'agg', { cause: 'c' });
console.log(a.name, a.message, a.cause, a.errors.length, Error.isError(a), Array.from(a.errors).length);
console.log(Object.prototype.toString.call(a), String(a));
const a2 = AggregateError([1], 'no-new');
console.log(a2 instanceof AggregateError);
console.log(Error.isError(new AggregateError([])), Error.isError(Error.prototype), Error.isError(new TypeError('t')));
class My extends Error {}
console.log(Error.isError(new My('x')), new My('x') instanceof Error, new My('x').name);
console.log(new Error('x').stack.split('\n')[0].startsWith('Error: x'));
const te = new TypeError('t'); console.log(te.name, te.message, te instanceof TypeError, te instanceof Error);
"#,
    ),
    (
        "d0-edge-typedarray-corners",
        r#"const u = new Uint8Array([3,1,2]);
console.log(u.map(x => x * 2) instanceof Uint8Array, u.map(x => x * 2).join(','));
console.log(u.sort().join(','), new Float64Array([10,2,1]).sort().join(','));
console.log(u.toSorted().join(','), u.with(1, 9).join(','), u.toReversed().join(','));
console.log(new Uint8Array([1,2,3]).toBase64({ alphabet: 'base64url' }), new Uint8Array([251,255]).toBase64({ alphabet: 'base64url' }));
console.log(Uint8Array.fromBase64('AQID', { alphabet: 'base64' }).join(','));
try { Uint8Array.fromBase64('A', { lastChunkHandling: 'strict' }); } catch (e) { console.log('strict', e.name); }
const f = new Float16Array([1.5, 65504, 1e5, -0]);
console.log(f.length, f[0], f[1], f[2], Object.is(f[3], -0), Float16Array.BYTES_PER_ELEMENT);
console.log(new Uint8Array(new ArrayBuffer(8), 2, 3).length, new Uint8Array(new ArrayBuffer(8), 2, 3).byteOffset);
console.log(Uint8Array.of(1,2,3).subarray(1).join(','), Uint8Array.from([4,5]).join(','));
console.log(new Uint8Array([1,2,3]).includes(2), new Uint8Array([1,2,3]).indexOf(3), new Uint8Array([1,2,3]).find(x => x > 1));
console.log(new Uint8Array([1,2,3]).reverse().join(','), new Uint8Array([1,2,3]).fill(7,1).join(','));
"#,
    ),
    (
        "d0-edge-proxy-corners",
        r#"const target = { a: 1, b: 2 };
const p = new Proxy(target, {
  ownKeys(t) { return ['a', 'b', 'c']; },
  getOwnPropertyDescriptor(t, k) { return { value: 9, writable: true, enumerable: true, configurable: true }; },
  isExtensible() { return true; },
  getPrototypeOf(t) { return Array.prototype; },
  setPrototypeOf(t, proto) { return true; },
});
try { console.log(Object.keys(p).join(','), p.c); } catch (e) { console.log('inv', e.name); }
const q = new Proxy({}, { get(t, k) { return k === 'x' ? 7 : undefined; }, has(t, k) { return k === 'y'; }, set(t, k, v) { t[k] = v * 2; return true; } });
q.x = 4; console.log(q.x, q.z, 'y' in q, 'z' in q);
const arr = new Proxy([1,2], { get(t, k, r) { if (k === '0') return 9; return Reflect.get(t, k, r); } });
console.log(arr[0], arr.length, [...arr].join(','));
function F(a, b) { this.sum = a + b; }
F.prototype.hi = function() { return this.sum; };
const PF = new Proxy(F, { construct(t, args, nt) { return { sum: args[0] * args[1] }; }, apply(t, th, args) { return args[0] - args[1]; } });
console.log(new PF(3, 4).sum, PF(9, 4));
console.log(PF.prototype === F.prototype);
try { Object.defineProperty(new Proxy({}, { defineProperty() { return false; } }), 'x', { value: 1 }); console.log('no throw'); } catch (e) { console.log('def', e.name); }
"#,
    ),
    (
        "d0-edge-class-private-static",
        r#"class A {
  #x = 1;
  static #s = 10;
  static #sm() { return 'sm'; }
  #pm() { return this.#x + 1; }
  static has(o) { return #x in o; }
  static getS() { return A.#s; }
  static callSm() { return A.#sm(); }
  static { this.block = this.getS() + 5; }
  m() { return this.#pm(); }
}
const a = new A();
console.log(a.m(), A.has(a), A.has({}), A.block, A.callSm());
class B extends A { #y = 2; get() { return super.m() + this.#y; } m() { return super.m() * 10; } }
console.log(new B().get(), new B().m());
class Base { static who() { return this.name; } get v() { return 1; } set v(x) { this._v = x; } }
class Derived extends Base { get v() { return super.v + 10; } set v(x) { super.v = x + 5; } }
const d = new Derived(); d.v = 2; console.log(d.v, d._v, Derived.who());
class C { static x = 1; static y = C.x + 1; }
console.log(C.x, C.y);
const E = class Named {}; console.log(E.name, new E().constructor.name);
const anon = class {}; console.log(anon.name);
class X { static #p = 3; static getP() { return this.#p; } }
class D extends X { }
console.log(X.getP());
class Y extends null { constructor() { return {}; } }
console.log(new Y() instanceof Y);
class Z { static get x() { return 5; } static set x(v) { this._x = v; } }
Z.x = 7; console.log(Z.x, Z._x);
"#,
    ),
    (
        "d0-edge-async-generator-edges",
        r#"const log = [];
async function* ag() {
  log.push('start');
  try { yield 1; yield 2; } finally { log.push('fin'); }
  return 3;
}
(async () => {
  const it = ag();
  console.log('call');
  console.log(JSON.stringify(await it.next()));
  console.log(JSON.stringify(await it.next()));
  console.log(JSON.stringify(await it.return(9)));
  console.log(log.join('|'));
})();
async function* inner() { yield 'a'; return 'r'; }
async function* outer() { const r = yield* inner(); yield r; }
(async () => { const out = []; for await (const v of outer()) out.push(v); console.log('yieldstar', out.join(',')); })();
async function f() { console.log('f1'); await 0; console.log('f2'); }
f();
Promise.resolve().then(() => console.log('p1')).then(() => console.log('p2')).then(() => console.log('p3')).then(() => console.log('p4'));
function* g() { try { yield 1; } catch (e) { yield 'caught:' + e; } finally { yield 'finally'; } }
const gi = g(); console.log(gi.next().value, gi.throw('E').value, gi.next().value, gi.next().done);
"#,
    ),
    (
        "d0-edge-fromasync-lazy-order",
        r#"const log = [];
const src = new Proxy({ length: 2, 0: 1, 1: 2 }, { get(t, k, r) { log.push('get:' + String(k)); return Reflect.get(t, k, r); } });
const p = Array.fromAsync(src, (v, i) => { log.push('m' + i); return v; });
log.push('sync');
Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3'));
p.then(a => { log.push('resolved:' + a.join(',')); console.log(log.join('|')); });
"#,
    ),
    (
        "d0-edge-fromasync-cap-lazy",
        r#"const big = { length: 1000001, get 0() { throw new Error('hit0'); } };
(async () => {
  try { await Array.fromAsync(big); console.log('ok'); } catch (e) { console.log('big:', e.message); }
  const log = [];
  const src = { length: 2, get 0() { log.push('g0'); return 1; }, get 1() { log.push('g1'); return Promise.resolve(2); } };
  const a = await Array.fromAsync(src, (v, i) => { log.push('m' + i); return v; });
  console.log(a.join(','), log.join('|'));
})();
"#,
    ),
    (
        "d0-edge-regexp-groups-flags",
        r#"const m = /a/.exec('a');
console.log('groups' in m, Object.keys(m).join(','), Object.getOwnPropertyDescriptor(m, 'groups').value);
const d = /(a)/d.exec('a');
console.log('groups' in d.indices, Object.keys(d.indices).join(','));
const gd = Object.getOwnPropertyDescriptor(RegExp.prototype, 'flags');
console.log(JSON.stringify({ e: gd.enumerable, c: gd.configurable }), typeof gd.get, gd.get.name, gd.get.length, gd.set);
console.log(RegExp.prototype.flags, /a/gi.flags, gd.get.call(/ab/im), gd.get.call(RegExp.prototype));
try { gd.get.call({}); } catch (e) { console.log(e.name); }
console.log(RegExp.prototype.toString.call(/a/g), new RegExp('').toString(), new RegExp('/').toString(), RegExp.prototype.toString.call({}));
"#,
    ),
    (
        "d0-edge-date-zone-overflow",
        r#"console.log(new Date(0).toString());
console.log(new Date('2024-07-01T12:00:00Z').toString());
console.log(new Date(0).toTimeString());
console.log(Date.parse('2024-02-30T00:00:00Z'), Date.parse('2024-04-31T00:00:00Z'), Date.parse('2024-02-32T00:00:00Z'));
"#,
    ),
    (
        "d0-edge-map-getorinsert",
        r#"const m = new Map([['a', 1]]);
console.log(typeof Map.prototype.getOrInsert, Map.prototype.getOrInsert.length, Map.prototype.getOrInsert.name, Map.prototype.getOrInsertComputed.length, Map.prototype.getOrInsertComputed.name);
console.log(m.getOrInsert('a', 2), m.getOrInsert('b', 3), m.size, m.get('b'));
console.log(m.getOrInsertComputed('c', k => k + '!'), m.getOrInsertComputed('c', () => 'x'), m.get('c'));
try { m.getOrInsertComputed('a', 1); } catch (e) { console.log(e.name); }
try { m.getOrInsertComputed('z', 1); } catch (e) { console.log(e.name, m.has('z')); }
const m2 = new Map();
m2.getOrInsertComputed(-0, k => { console.log(Object.is(k, -0)); return 5; });
console.log(m2.has(0), m2.get(0), typeof Set.prototype.getOrInsert);
const desc = Object.getOwnPropertyDescriptor(Map.prototype, 'getOrInsert');
console.log(desc.writable, desc.enumerable, desc.configurable);
"#,
    ),
    (
        "d0-edge-asyncgen-queued-return",
        r#"const log = [];
async function* ag() { log.push('start'); try { yield 1; log.push('after1'); } finally { log.push('fin'); } }
const it = ag();
const p1 = it.next(); p1.then(r => log.push('p1:' + JSON.stringify(r)));
const p2 = it.return(7); p2.then(r => log.push('p2:' + JSON.stringify(r)));
const p3 = it.next(); p3.then(r => log.push('p3:' + JSON.stringify(r)));
Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3')).then(() => log.push('t4')).then(() => console.log(log.join('|')));
"#,
    ),
    (
        "d0-edge-class-static-field-define",
        r#"class N { static name = 'N'; static x = 1; static ['y' + 'z'] = 2; }
console.log(N.name, N.x, N.yz);
const d = Object.getOwnPropertyDescriptor(N, 'name');
console.log(d.writable, d.enumerable, d.configurable);
const F = class { static name = 'X'; };
console.log(F.name);
class P { static get q() { return 3; } }
console.log(P.name, P.q, typeof P.getOwnPropertyDescriptor);
"#,
    ),
    (
        "d0-edge-regexp-corners",
        r#"console.log(/(?<=a)b/.test('ab'), /(?<=a)b/.test('cb'));
console.log(/(a)\1/.test('aa'), /(\w+)\s\1/.exec('hi hi')[0]);
const r = /a/y; r.lastIndex = 1; console.log(r.exec('baa')[0], r.lastIndex);
const d = /(?<x>b)(c)/d.exec('abc'); console.log(JSON.stringify(d.indices), JSON.stringify(d.indices.groups));
console.log('a1b2'.replace(/(\d)/g, (m, p1, off, s) => `[${m},${p1},${off}]`));
console.log('a,b,c'.split(/,/, 2).join('|'), /x/.exec('abc'));
const g = /a/g; console.log('aaa'.replace(g, 'b'), g.lastIndex);
console.log(/\p{Script=Greek}/u.test('α'), /\p{Emoji}/u.test('😀'));
console.log(RegExp.prototype.flags, /a/gimsuy.flags);
console.log('foo'.match(/(o)/g).join(','), 'foo'.search(/o/));
const sticky = /a/y; sticky.lastIndex = 0; console.log(sticky.test('a'), sticky.lastIndex, sticky.test('a'));
"#,
    ),
    (
        "d0-edge-regexp-proto-accessors-compile",
        r#"const p = RegExp.prototype;
console.log(Reflect.ownKeys(p).map(k => typeof k === 'symbol' ? 'sym' : k).join(','));
for (const k of ['dotAll','flags','global','hasIndices','ignoreCase','multiline','source','sticky','unicode','unicodeSets']) {
  const d = Object.getOwnPropertyDescriptor(p, k);
  console.log(k, typeof d.get, d.get.name, d.get.length, d.set, d.enumerable, d.configurable);
}
const show = (l, f) => { try { console.log(l, JSON.stringify(f())); } catch (e) { console.log(l, e.name); } };
const srcGet = Object.getOwnPropertyDescriptor(p, 'source').get;
const globGet = Object.getOwnPropertyDescriptor(p, 'global').get;
const flagsGet = Object.getOwnPropertyDescriptor(p, 'flags').get;
console.log(srcGet.call(p), globGet.call(p), JSON.stringify(flagsGet.call(p)));
console.log(srcGet.call(/a\/b/g), globGet.call(/a/g), flagsGet.call(/ab/gim));
show('src-obj', () => srcGet.call({}));
show('glob-obj', () => globGet.call({}));
show('src-null', () => srcGet.call(null));
console.log(JSON.stringify(flagsGet.call({})));
const r = /a/g; r.lastIndex = 2;
console.log(r.compile('b', 'i') === r, r.source, r.flags, r.lastIndex, r.test('B'));
const r2 = /a/; r2.compile(/c/g); console.log(r2.source, r2.flags);
const r3 = /a/;
show('badpat', () => { r3.compile('['); });
show('badflag', () => { r3.compile('b', 'gg'); });
console.log([r3.source, r3.flags].join('|'));
show('recv', () => RegExp.prototype.compile.call({}, 'a'));
const dc = Object.getOwnPropertyDescriptor(p, 'compile');
console.log(dc.writable, dc.enumerable, dc.configurable, dc.value.name, dc.value.length);
const re = /a/g;
console.log(Reflect.ownKeys(re).map(String).join(','), Object.prototype.hasOwnProperty.call(re, '0'), Object.prototype.hasOwnProperty.call(re, 'length'));
const ld = Object.getOwnPropertyDescriptor(re, 'lastIndex');
console.log(ld.writable, ld.enumerable, ld.configurable, ld.value);
"#,
    ),
    (
        "d0-edge-arraybuffer-resizable",
        r#"const show = (l, f) => { try { console.log(l, JSON.stringify(f())); } catch (e) { console.log(l, e.name); } };
const b = new ArrayBuffer(8, { maxByteLength: 16 });
console.log(b.byteLength, b.maxByteLength, b.resizable, b.detached, typeof b.resize, typeof b.transfer, typeof b.transferToFixedLength);
b.resize(4); console.log(b.byteLength, b.maxByteLength, b.resizable);
b.resize(12); console.log(b.byteLength);
const b2 = b.transfer();
console.log(b.byteLength, b.detached, b.resizable, b.maxByteLength, b2.byteLength, b2.resizable, b2.maxByteLength);
const b3 = new ArrayBuffer(8, { maxByteLength: 16 });
const b4 = b3.transferToFixedLength();
console.log(b3.byteLength, b3.detached, b4.byteLength, b4.resizable, b4.maxByteLength);
const b5 = new ArrayBuffer(4);
console.log(b5.resizable, b5.maxByteLength, b5.detached);
show('maxlt', () => new ArrayBuffer(8, { maxByteLength: 4 }));
show('resizefixed', () => new ArrayBuffer(4).resize(8));
show('resizebig', () => new ArrayBuffer(4, { maxByteLength: 8 }).resize(9));
show('neg', () => new ArrayBuffer(-1));
console.log(Reflect.ownKeys(ArrayBuffer.prototype).map(k => typeof k === 'symbol' ? 'sym' : k).join(','));
const d = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'resizable');
console.log(typeof d.get, d.get.name, d.get.length, d.enumerable, d.configurable);
show('getterproto', () => d.get.call({}));
const t = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'transfer');
console.log(t.value.name, t.value.length, t.writable, t.enumerable, t.configurable);
const bl = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'byteLength').get;
console.log(bl.call(new ArrayBuffer(6)), bl.call(b4));
const ab = new ArrayBuffer(4);
console.log(Reflect.ownKeys(ab).length, Object.getOwnPropertyNames(ab).length, Object.prototype.hasOwnProperty.call(ab, 'byteLength'), Object.getOwnPropertyDescriptor(ab, 'byteLength'));
"#,
    ),
    (
        "d0-edge-iterator-concat",
        r#"console.log(typeof Iterator.concat, Iterator.concat.name, Iterator.concat.length);
const d = Object.getOwnPropertyDescriptor(Iterator, 'concat');
console.log(d.writable, d.enumerable, d.configurable);
console.log([...Iterator.concat([1,2],[3],new Set([4]))].join(','));
console.log([...Iterator.concat([1],['a','b'])].join(','));
const it = Iterator.concat([1,2],[3]);
console.log(it[Symbol.toStringTag], Object.prototype.toString.call(it));
console.log(JSON.stringify(it.next()), JSON.stringify(it.next()), JSON.stringify(it.next()), JSON.stringify(it.next()));
const show = (l, f) => { try { console.log(l, JSON.stringify(f())); } catch (e) { console.log(l, e.name); } };
show('prim', () => Iterator.concat([1], 5));
show('obj', () => Iterator.concat({}));
console.log(Reflect.ownKeys(Iterator).map(k => typeof k === 'symbol' ? 'sym' : k).join(','));
const log = [];
const src = { [Symbol.iterator]() { log.push('iter'); return [7,8].values(); } };
const c = Iterator.concat([0], src);
log.push('created');
c.next(); log.push('after1');
c.next(); c.next(); c.next(); log.push('afterdone');
console.log(log.join(','));
const rlog = [];
const it2 = Iterator.concat({ [Symbol.iterator]() { let i = 0; return { next() { return { value: i++, done: false }; }, return() { rlog.push('return'); return { done: true }; } }; } });
console.log(it2.next().value);
console.log(JSON.stringify(it2.return()));
console.log(rlog.join(','));
"#,
    ),
    (
        "d0-edge-function-length-defaults-rest",
        r#"function f(a, b = 1, c) {}
function g(a, ...r) {}
function h(a, b, c) {}
const bnd = h.bind(null, 1, 2);
console.log(f.length, g.length, h.length, bnd.length, ((a, b = 2) => {}).length, ((...x) => {}).length, (function(){}).length, bnd.bind(null, 1, 2, 3).length);
console.log((function(a, b=1, c) {}).length);
console.log((function(a, {b}, c = 1, ...d) {}).length);
const obj = { m(a, b = 2) {}, get p() { return 1; }, set p(v) {} };
console.log(obj.m.length, Object.getOwnPropertyDescriptor(obj, 'p').get.length, Object.getOwnPropertyDescriptor(obj, 'p').set.length);
class C { constructor(a, b = 1) {} static s(a, ...b) {} m(a, b) {} }
console.log(C.length, C.s.length, C.prototype.m.length);
console.log(Function.prototype.bind.call(function(a,b,c){}, null, 1).length);
console.log((function(a,b,c=1){return a}).length, (function(a,b=1,c){return a}).length, (function(a=1,...rest){}).length);
console.log((async function(a, b=1){}).length, (async function*(a, b){}).length, (function*(a, b=1){}).length);
console.log((function({a}, [b]) {}).length, (function({a = 1}, b) {}).length);
const arrow = (x, y = 1) => x + y; console.log(arrow.length, arrow.name);
const dl = Object.getOwnPropertyDescriptor(f, 'length');
console.log(dl.writable, dl.enumerable, dl.configurable, dl.value);
"#,
    ),
    (
        "d0-edge-typedarray-own-keys-symbols",
        r#"const u = new Uint8Array([1,2,3]);
u[Symbol.for('x')] = 1;
console.log(Reflect.ownKeys(u).map(k => typeof k === 'symbol' ? 'sym' : k).join(','));
console.log(Object.keys(u).join(','), Object.getOwnPropertyNames(u).join(','));
console.log(Object.prototype.hasOwnProperty.call(u, 'length'), 'length' in u, u.length, Object.getOwnPropertyDescriptor(u, 'length'));
const d0 = Object.getOwnPropertyDescriptor(u, '0');
console.log(d0.writable, d0.enumerable, d0.configurable, d0.value);
console.log(Object.prototype.hasOwnProperty.call(u, '5'), Object.getOwnPropertyDescriptor(u, '5'));
const ab = new ArrayBuffer(4);
console.log(Reflect.ownKeys(ab).length, Object.getOwnPropertyNames(ab).length, Object.prototype.hasOwnProperty.call(ab, 'byteLength'), Object.getOwnPropertyDescriptor(ab, 'byteLength'));
const re = /a/g;
console.log(Reflect.ownKeys(re).length, Reflect.ownKeys(re).map(String).join(','), Object.prototype.hasOwnProperty.call(re, '0'), Object.prototype.hasOwnProperty.call(re, 'length'));
const ld = Object.getOwnPropertyDescriptor(re, 'lastIndex');
console.log(ld.writable, ld.enumerable, ld.configurable);
const K = Uint8Array;
const a = new K(2);
console.log(K.name, K.BYTES_PER_ELEMENT, K.length, a.length, a.byteLength, a.byteOffset, a.buffer.byteLength, a.BYTES_PER_ELEMENT);
const f = new Float16Array([1.5, 65504, 1e5, -0]);
console.log(f.length, f[0], f[1], f[2], Object.is(f[3], -0));
"#,
    ),
    (
        "d0-edge-error-own-descriptors",
        r#"const e = new Error('m', { cause: 5 });
const md = Object.getOwnPropertyDescriptor(e, 'message');
console.log(md.enumerable, md.writable, md.configurable, md.value);
const cd = Object.getOwnPropertyDescriptor(e, 'cause');
console.log(cd.enumerable, cd.writable, cd.configurable, cd.value);
console.log(Object.keys(e).length, Object.getOwnPropertyNames(e).sort().join(','));
console.log(Error.isError(e), Error.isError({ name: 'Error' }), Error.isError(new Proxy(new Error('z'), {})));
const ae = new AggregateError([new Error('a')], 'all', { cause: 1 });
console.log(ae.name, ae.message, ae.errors.length, ae.cause, ae instanceof Error);
class MyErr extends Error { constructor(m) { super(m); this.name = 'MyErr'; } }
const me = new MyErr('z');
console.log(me instanceof MyErr, me instanceof Error, me.message, me.name, String(me));
const e2 = new Error('x'); console.log(Object.prototype.hasOwnProperty.call(e2, 'cause'), Object.prototype.hasOwnProperty.call(new Error('x', { cause: undefined }), 'cause'));
console.log(new TypeError('t') instanceof Error, new RangeError('r') instanceof TypeError, Error.prototype.name, Error.prototype.message.length);
"#,
    ),
    (
        "d0-edge-array-more-corners",
        r#"console.log(Array.prototype[Symbol.unscopables].findLast, Array.prototype[Symbol.unscopables].toSpliced);
const ud = Object.getOwnPropertyDescriptor(Array.prototype, Symbol.unscopables);
console.log(ud.enumerable, ud.writable, ud.configurable, Object.getPrototypeOf(Array.prototype[Symbol.unscopables]));
try { [1,2].with(5, 0); } catch (e) { console.log(e.name); }
const holes = [1,,3];
holes.forEach((x,i)=>console.log('fe',i,x));
console.log(holes.map(x=>x).length, holes.length, 1 in holes, Object.keys(holes).join(','), JSON.stringify(holes));
console.log([1,2,3].reduceRight((a,b)=>a+'-'+b));
console.log(Array.prototype.copyWithin.length, Array.prototype.toSorted.length, Array.prototype.toReversed.length, Array.prototype.with.length, Array.prototype.toSpliced.length, Array.prototype.findLast.length);
console.log([1,2,3].with(-1, 7).join(','), [1,2,3].toSpliced(-2, 1, 9).join(','), [1,2,3].at(-2), [3,1,2].toSorted().join(','));
console.log([1,[2,[3]]].flat(2).join(','), [1,2].flatMap(x=>[x,x*2]).join(','));
console.log(Array.of(7).join(','), Array.from({length:3}, (_,i)=>i).join(','));
console.log([NaN].includes(NaN), [NaN].indexOf(NaN));
const s=[1,2,3]; s.splice(1,1,8,9); console.log(s.join(','));
console.log([1,2,3].findLast(x=>x<3), [1,2,3].findLastIndex(x=>x>1), [1,2,3].entries().next().value.join(':'));
console.log(Object.keys(Array.prototype[Symbol.unscopables]).join(','));
"#,
    ),
    (
        "d0-edge-json-object-more",
        r#"const o = { a: 1, b: [2, 3], c: { d: 'x' } };
console.log(JSON.stringify(o), JSON.stringify(o, null, 2));
console.log(JSON.stringify(o, ['a', 'c']), JSON.stringify(o, (k, v) => typeof v === 'number' ? v * 2 : v));
console.log(JSON.parse('{"a":1}', (k, v) => v), JSON.parse('{"a":1,"b":2}', (k, v, ctx) => k === 'a' ? v : v * 2));
console.log(JSON.stringify({ toJSON() { return { x: 1 }; } }), JSON.stringify(undefined), JSON.stringify('a\n'));
console.log(JSON.stringify([1, undefined, function(){}, Symbol('x')]));
console.log(JSON.stringify(-0), JSON.stringify(NaN), JSON.stringify(Infinity));
console.log(JSON.rawJSON('123').rawJSON, JSON.stringify({ x: JSON.rawJSON('123') }), JSON.isRawJSON(JSON.rawJSON('1')));
try { JSON.parse('{bad}'); } catch (e) { console.log(e.name); }
console.log(Object.hasOwn({ a: 1 }, 'a'), Object.hasOwn({}, 'toString'), Object.hasOwn([1], '0'));
console.log(Object.getOwnPropertyDescriptors({ a: 1 }).a.enumerable);
console.log(JSON.stringify(Object.fromEntries([['a', 1], ['b', 2]])));
console.log(Object.entries({ b: 1, a: 2 }).flat().join(','));
console.log(Object.values({ b: 1, a: 2 }).join(','));
const frozen = Object.freeze({ a: 1 });
console.log(Object.isFrozen(frozen), Object.isSealed(frozen), Object.isExtensible(frozen));
const { a, ...rest } = { a: 1, b: 2, c: 3 };
console.log(a, rest.b, rest.c);
const sym = Symbol('k');
const withSym = { [sym]: 1, x: 2 };
console.log(JSON.stringify(Object.keys(withSym)), Object.getOwnPropertySymbols(withSym).length);
console.log(JSON.stringify([1, { a: [2] }], null, 1));
"#,
    ),
    (
        "d0-edge-date-more-corners",
        r#"const d = new Date(Date.UTC(2024, 0, 31, 23, 59, 58, 123));
console.log(d.getTime(), d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate(), d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds(), d.getUTCMilliseconds());
console.log(d.getUTCDay(), d.toISOString(), d.toJSON(), d.valueOf());
console.log(new Date('2024-01-31').toISOString(), Date.parse('2024-01-31T23:59:58.123Z'));
console.log(new Date('2024-01-31T23:59:58+02:00').toISOString());
console.log(Date.UTC(2024, 0, 31, 25, 0, 0), new Date(Date.UTC(2024, 12, 1)).toISOString());
console.log(String(new Date(NaN)), new Date(NaN).getTime(), JSON.stringify(new Date(NaN)));
console.log(new Date(Date.UTC(275760, 8, 13)).toISOString(), new Date(8.64e15 + 1).getTime());
console.log(Date.parse('+010000-01-01T00:00:00.000Z'), Date.parse('-000001-01-01T00:00:00.000Z'));
console.log(new Date(Date.UTC(2024, 1, 29)).toISOString(), new Date(Date.UTC(2024, 1, 30)).toISOString());
console.log(Date.now() > 0, new Date(0).getTime(), Object.prototype.toString.call(new Date(0)));
console.log(new Date(2024, 0, 1).getFullYear(), new Date(2024, 0, 1).getHours());
"#,
    ),
    (
        "d0-edge-generator-async-more",
        r#"function* g() { yield 1; yield 2; return 3; }
console.log([...g()].join(','));
const it = g(); console.log(it.next().value, it.next().value, JSON.stringify(it.next()));
function* h() { const x = yield* [4,5]; return x + 1; }
const hi = h(); console.log(hi.next().value, hi.next().value, JSON.stringify(hi.next(10)));
function* fin() { try { yield 1; yield 2; } finally { console.log('finally'); } }
const fi = fin(); console.log(fi.next().value); console.log(JSON.stringify(fi.return(9)));
function* thr() { try { yield 1; } catch (e) { console.log('caught', e); } }
const ti = thr(); ti.next(); ti.throw('boom');
const gen = g(); console.log([...gen].length, gen[Symbol.iterator]() === gen, Object.prototype.toString.call(gen));
(async () => {
  const results = await Promise.all([1, Promise.resolve(2)]);
  console.log('all', results.join(','));
  const settled = await Promise.allSettled([Promise.resolve(1), Promise.reject(new Error('no'))]);
  console.log('settled', settled.map(s=>s.status).join(','));
  const race = await Promise.race([Promise.resolve('a'), new Promise(()=>{})]);
  console.log('race', race);
  const any = await Promise.any([Promise.reject(1), Promise.resolve(2)]);
  console.log('any', any);
  const seq = [];
  for await (const x of [Promise.resolve(1), 2]) seq.push(x);
  console.log('fa', seq.join(','));
  const ag = async function*() { yield 1; yield await Promise.resolve(2); };
  const out = [];
  for await (const x of ag()) out.push(x);
  console.log('ag', out.join(','));
})();
console.log('sync');
"#,
    ),
    (
        "d0-edge-regexp-more-corners",
        r#"const m = /(?<year>\d{4})-(?<month>\d{2})/d.exec('2024-12');
console.log(m[0], m.index, m.input, m.groups.year, m.groups.month, m.indices[0].join(':'), m.indices.groups.year.join(':'));
console.log(/(?<=a)b/.test('ab'), /(?<!a)b/.test('cb'));
console.log(/\p{Script=Greek}/u.test('α'), /\p{L}/u.test('a'));
console.log(/a/gi.flags, /a/gi.source, new RegExp('a/b').source, new RegExp('').source);
console.log(/^a$/m.test('x\na'), /a.b/s.test('a\nb'));
console.log(/a/y.exec('ba'), (() => { const r = /a/y; r.lastIndex = 1; return r.exec('ba'); })());
console.log('a1b2'.replace(/\d/g, d => '[' + d + ']'));
console.log('a1b2'.match(/\d/g).join(','));
console.log([...'a1b2'.matchAll(/(?<d>\d)/g)].map(x=>x.groups.d).join(','));
const r = /a/g; console.log(r.test('a'), r.lastIndex, r.test('a'), r.lastIndex);
console.log(/[\q{ab|c}&&\q{ab|d}]/v.test('ab'), RegExp.escape('a+b'));
console.log(/a/.exec('ba').index, RegExp.prototype.exec.call(/a/, 'ba')[0]);
console.log(/(a)|(b)/.exec('b')[1]);
console.log(new RegExp('(?<x>a)').exec('a').groups.x);
console.log('aaa'.split(/a/).length, 'a1b2'.split(/(\d)/).join('|'));
console.log(/a/.toString(), /a/gi.toString());
"#,
    ),
    (
        "d0-edge-proxy-class-more",
        r#"const log = [];
const p = new Proxy({ a: 1, b: 2 }, {
  get(t, k, r) { log.push('get:' + String(k)); return Reflect.get(t, k, r); },
  set(t, k, v, r) { log.push('set:' + String(k) + '=' + v); return Reflect.set(t, k, v, r); },
  has(t, k) { log.push('has:' + String(k)); return Reflect.has(t, k); },
  ownKeys(t) { log.push('keys'); return Reflect.ownKeys(t); },
  getOwnPropertyDescriptor(t, k) { log.push('desc:' + String(k)); return Reflect.getOwnPropertyDescriptor(t, k); },
  deleteProperty(t, k) { log.push('del:' + String(k)); return Reflect.deleteProperty(t, k); },
});
console.log(p.a); p.c = 3; console.log('a' in p, Object.keys(p).join(','), delete p.a, p.a);
console.log(log.join('|'));
const f = new Proxy(function(x, y) { return x + y; }, { apply(t, thisArg, args) { return t(...args) * 2; }, construct(t, args, nt) { return { made: args[0] }; } });
console.log(f(2, 3), new f(9).made, f.name, f.length, typeof f);
const { proxy, revoke } = Proxy.revocable({ x: 1 }, {});
console.log(proxy.x); revoke();
try { proxy.x; } catch (e) { console.log(e.name); }
try { Object.keys(new Proxy({}, { ownKeys() { return ['a']; } })); } catch (e) { console.log('inv', e.name); }
console.log(new Proxy([1,2], {}).length, Array.isArray(new Proxy([], {})));
class A { static s = 1; x = 2; #p = 3; constructor(y) { this.y = y; } getP() { return this.#p; } static m() { return 'sm'; } }
class B extends A { constructor(y) { super(y); this.z = 4; } getP() { return super.getP() + 1; } }
const b = new B(7);
console.log(b.x, b.y, b.z, b.getP(), A.s, A.m(), b instanceof A, Object.getPrototypeOf(B) === A);
function Old() {}
class New extends Old {}
console.log(Object.getPrototypeOf(New) === Old);
class D { static #priv = 5; static getPriv() { return D.#priv; } }
console.log(D.getPriv());
class E { static { this.v = 9; } }
console.log(E.v);
"#,
    ),
    (
        "d0-edge-string-js-whitespace",
        r#"const show = (s) => JSON.stringify(s);
console.log(show('\ufeff abc \ufeff'.trim()), show('\u0085abc\u0085'.trim()));
console.log(show('\ufeff abc'.trimStart()), show('abc \ufeff'.trimEnd()));
console.log(show('\u00a0\u2003\u2028 abc \u3000\ufeff'.trim()));
console.log(show('\u0085 abc \u0085'.trimStart()), show('\ufeff\u0085'.trim()));
console.log(Number('\ufeff 12 '), Number('\u0085 12'), Number('\ufeff'), Number('\u00a0'));
console.log(['\ufeff'.trim().length, '\u0085'.trim().length].join(','));
"#,
    ),
    (
        "d0-edge-string-split-limit-coercion",
        r#"const s = 'a,b,c';
console.log(s.split(',', Infinity).length, s.split(',', -Infinity).length);
console.log(s.split(',', NaN).length, s.split(',', 0).length);
console.log(s.split(',', -1).join('|'), s.split(',', undefined).join('|'));
console.log(s.split(',', 2).join('|'), s.split(',', '2').join('|'), s.split(',', 'x').length);
console.log('a1b2c'.split(/\d/, Infinity).length, 'a1b2c'.split(/\d/, 1).join('|'));
console.log('a1b2'.split(/(\d)/, 2).join('|'), 'a1b2'.split(/(\d)/, -1).join('|'));
console.log('a'.split(undefined, 0).length, 'a'.split(undefined).join('|'), 'a'.split(undefined, 1).length);
console.log('a'.split(undefined, -1).length);
"#,
    ),
    (
        "d0-edge-regexp-test-custom-exec",
        r#"const r1 = { exec(s) { console.log('exec1:' + s); return null; } };
console.log(RegExp.prototype.test.call(r1, 'abc'));
const r2 = { exec(s) { return ['x']; } };
console.log(RegExp.prototype.test.call(r2, 'abc'));
try { RegExp.prototype.test.call({ exec() { return 5; } }, 'a'); } catch (e) { console.log('nonobj', e.name); }
try { RegExp.prototype.test.call({}, 'a'); } catch (e) { console.log('missing', e.name); }
let seen = '';
const r4 = { x: 7, exec(s) { seen = this.x + ':' + s; return null; } };
console.log(RegExp.prototype.test.call(r4, 'z'), seen);
const r3 = /a/;
console.log(r3.test('a'), RegExp.prototype.test.call(r3, 'ba'), r3.lastIndex);
const g = /a/g;
g.lastIndex = 0;
console.log(RegExp.prototype.test.call(g, 'ba'), g.lastIndex);
"#,
    ),
    (
        "d0-edge-date-invalid-timezone-offset",
        r#"const bad = new Date(NaN);
const bad2 = new Date('not a date');
console.log(Number.isNaN(bad.getTimezoneOffset()), Number.isNaN(bad2.getTimezoneOffset()));
console.log(Number.isNaN(bad.getFullYear()), Number.isNaN(bad.getHours()), Number.isNaN(bad.getMinutes()));
console.log(Number.isNaN(new Date(8.64e15 + 1).getTimezoneOffset()));
const ok = new Date(0);
const off = ok.getTimezoneOffset();
console.log(typeof off, Number.isInteger(off), off === off, Number.isNaN(off));
"#,
    ),
];

const D0_CASES: &[(&str, &str)] = &[
    (
        "d0-fib",
        "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\nconsole.log(fib(15));\n",
    ),
    (
        "d0-loop-squares",
        "let t = 0;\nfor (let i = 0; i < 5; i++) { t = t + i * i; }\nconsole.log(t);\n",
    ),
    (
        "d0-array-sum",
        "const a = [10, 20, 30];\nlet s = 0;\nfor (let i = 0; i < a.length; i++) { s = s + a[i]; }\nconsole.log(s);\nconsole.log(a.length);\n",
    ),
    (
        "d0-object-mutate",
        "const o = {x: 5, y: 7};\no.x = o.x + 20;\nconsole.log(o.x + o.y);\n",
    ),
    (
        "d0-string-build",
        "let s = \"ab\";\nfor (let i = 0; i < 3; i++) { s = s + \"c\"; }\nconsole.log(s);\n",
    ),
    (
        "d0-while",
        "let n = 5;\nlet s = 0;\nwhile (n > 0) { s = s + n; n = n - 1; }\nconsole.log(s);\n",
    ),
    (
        "d0-logical-single-eval",
        "let n = 0;\nfunction f() { n = n + 1; return 1; }\nconsole.log(f() || 2);\nconsole.log(n);\nlet m = 0;\nfunction g() { m = m + 1; return 0; }\nconsole.log(g() && 2);\nconsole.log(m);\n",
    ),
    (
        "d0-logical-order",
        "const o = [];\nfunction p() { o.push(\"p\"); return 0; }\nfunction q() { o.push(\"q\"); return 1; }\nconsole.log(p() || q());\nconsole.log(o.join(\",\"));\no.length = 0;\nconsole.log(q() && p());\nconsole.log(o.join(\",\"));\n",
    ),
    (
        "d0-logical-nested",
        "console.log(0 || 0 || 3);\nconsole.log(1 && 2 && 3);\nconsole.log(0 && 2 && 3);\nconsole.log(0 || 2 && 3);\n",
    ),
    (
        "d0-logical-this-args",
        "const o = { x: 5, m: function (a) { return this.x && arguments[0]; } };\nconsole.log(o.m(7));\nconsole.log(o.m(0));\n",
    ),
    (
        "d0-logical-shortcircuit",
        "function boom() { throw new Error(\"boom\"); }\nconsole.log(1 || boom());\nconsole.log(0 && boom());\n",
    ),
    (
        "d0-named-fn-expr",
        "const g = function has(v) { return v === 0 ? 1 : has(v - 1) + 1; };\nconsole.log(g(3));\n",
    ),
    (
        "d0-object-spread",
        "const a = { x: 1, y: 2 };\nconst b = { z: 3, ...a };\nconsole.log(JSON.stringify(b));\nconst c = { ...a, x: 5 };\nconsole.log(JSON.stringify(c));\nconst g = { get k() { return 7; } };\nconsole.log(JSON.stringify({ ...g }));\n",
    ),
    (
        "d0-array-destructuring",
        "const [a, b] = [1, 2];\nconsole.log(a + \":\" + b);\nconst [x = 5, y = 7] = [undefined, 3];\nconsole.log(x + \":\" + y);\nconst [p, , q] = [1, 2, 3];\nconsole.log(p + \":\" + q);\nconst [m, n = 9] = [null];\nconsole.log(String(m) + \":\" + n);\n",
    ),
    (
        "d0-primitive-props-split",
        "const n = 5;\nconsole.log(String(n.foo));\nconsole.log(JSON.stringify(\"a1b1c\".split(1)));\nconsole.log(JSON.stringify(\"abc\".split(undefined)));\nconsole.log(\"abc\".toLocaleUpperCase());\nconst a = [];\nconst k = \"0\";\na[k] = 7;\nconsole.log(a[0]);\nconsole.log(JSON.stringify(/re/g));\n",
    ),
    (
        "d0-logical-chain",
        "const a = 0 || \"x\" || \"y\";\nconst b = \"\" || 0 || 7;\nconst c = 1 && 2 && 3;\nconst d = 0 && 2;\nconsole.log(a + \"|\" + b + \"|\" + c + \"|\" + d);\n",
    ),
    (
        "d0-optional-field",
        "const o = {a: {b: 3}};\nconst n = null;\nconst u = undefined;\nconsole.log(o?.a?.b);\nconsole.log(o?.missing?.x);\nconsole.log(n?.a);\nconsole.log(u?.a?.b);\nconsole.log(JSON.stringify([n?.a, u?.b, o?.a?.b]));\n",
    ),
    (
        "d0-optional-computed",
        "const o = {x: 1, y: 2};\nconst k = \"y\";\nconsole.log(o?.[k]);\nconsole.log(null?.[k]);\nlet calls = 0;\nfunction key() { calls = calls + 1; return \"x\"; }\nconst t = null;\nconsole.log(t?.[key()]);\nconsole.log(calls);\nconsole.log(o?.[key()]);\nconsole.log(calls);\n",
    ),
    (
        "d0-optional-call-this",
        "const o = {v: 41, m: function (x) { return this.v + x; }};\nconsole.log(o?.m(1));\nconsole.log(o?.m?.(2));\nconsole.log(o.m?.(3));\nconst n = null;\nconsole.log(n?.m?.(4));\nconst f = null;\nconsole.log(f?.(1));\nfunction add(a, b) { return a + b; }\nconsole.log(add?.(2, 3));\nconsole.log(o?.v);\n",
    ),
    (
        "d0-optional-short-circuit",
        "const n = null;\nfunction boom() { throw new Error(\"boom\"); }\nconsole.log(n?.b.c.d);\nconsole.log(n?.b());\nconsole.log(n?.[boom()]);\nconst o = {x: null};\ntry { console.log(o?.x.y); } catch (e) { console.log(e.name); }\nconst log = [];\nfunction side(v) { log.push(v); return v; }\nconst z = null;\nconst r = z?.[side(\"k\")](side(\"a\"));\nconsole.log(String(r));\nconsole.log(log.length);\nconsole.log(o?.x?.y);\n",
    ),
    (
        "d0-optional-string-method",
        "const s = \"route\";\nconsole.log(s?.startsWith(\"ro\"));\nconsole.log(s?.endsWith(\"zz\"));\nconst n = undefined;\nconsole.log(n?.startsWith(\"ro\"));\nconst f = s?.slice;\nconsole.log(typeof f);\n",
    ),
    (
        "d0-optional-paren-call-spread",
        "const o = {x: 7, m: function () { return this === o; }};\nconsole.log((o?.m)());\ntry { (null?.m)(); } catch (e) { console.log(e.name); }\nfunction add(a, b, c) { return a + b + c; }\nconst xs = [1, 2];\nconsole.log(add?.(...xs, 3));\nconsole.log(null?.(1));\n",
    ),
    (
        "d0-nullish-coalesce",
        "console.log(null ?? \"a\");\nconsole.log(undefined ?? \"b\");\nconsole.log(0 ?? \"c\");\nconsole.log(\"\" ?? \"d\");\nconsole.log(false ?? \"e\");\nconsole.log((0 / 0) ?? \"f\");\nconst a = null ?? 1 ?? 2;\nconst b = undefined ?? null ?? 3;\nconsole.log(a);\nconsole.log(b);\nconsole.log(String((null ?? undefined) ?? \"z\"));\n",
    ),
    (
        "d0-nullish-single-eval",
        "let calls = 0;\nfunction f(v) { calls = calls + 1; return v; }\nconsole.log(f(null) ?? f(\"x\"));\nconsole.log(calls);\ncalls = 0;\nconsole.log(f(0) ?? f(\"y\"));\nconsole.log(calls);\ncalls = 0;\nconsole.log(f(undefined) ?? f(false));\nconsole.log(calls);\n",
    ),
    (
        "d0-optional-nullish-mix",
        "const o = {a: {b: 0}};\nconsole.log(o?.a?.b ?? 9);\nconsole.log(o?.z?.b ?? 9);\nconst n = null;\nconsole.log(n?.a.b ?? 7);\nlet x = null;\nx ??= 5;\nconsole.log(x);\nx ??= 9;\nconsole.log(x);\n",
    ),
    (
        "d0-arr-lastindexof",
        "const a = [1, 2, 1, 3];\nconsole.log(a.lastIndexOf(1));\nconsole.log(a.lastIndexOf(1, 1));\nconsole.log(a.lastIndexOf(1, 0/0));\nconsole.log(a.lastIndexOf(9));\n",
    ),
    (
        "d0-bind-this",
        "const o = { x: 5, f: function () { return this.x; } };\nconst g = o.f.bind(o);\nconsole.log(g());\nconst h = (function () { return this.y; }).bind({ y: 9 });\nconsole.log(h());\n",
    ),
    (
        "d0-array-str-index",
        "const a = [10, 20];\nconst k = \"0\";\nconsole.log(a[k]);\nconsole.log(a[\"1\"]);\n",
    ),
    (
        "d0-ternary-logic",
        "const x = 7;\nconsole.log(x > 3 ? x * 2 : x);\nconsole.log(x > 3 && x < 10);\n",
    ),
    (
        "d0-try-catch",
        "let x = 0;\ntry { throw 41; } catch (e) { x = e + 1; }\nconsole.log(x);\n",
    ),
    (
        "d0-shape-transition",
        "const o = {x: 1};\no.y = 42;\nconsole.log(o.x + o.y);\nconsole.log(o.y);\n",
    ),
    (
        "d0-string-eq-len",
        "const s = \"route\";\nconsole.log(s === \"route\");\nconsole.log(s.length);\n",
    ),
    (
        "d0-nested-object",
        "const o = {p: {q: 42}};\nconsole.log(o.p.q);\n",
    ),
    (
        "d0-array-of-objects",
        "const a = [{v: 1}, {v: 2}];\nconsole.log(a[0].v + a[1].v);\n",
    ),
    (
        "d0-closure-capture",
        "function make(n) { return function () { return n + 1; }; }\nconst f = make(41);\nconsole.log(f());\n",
    ),
    (
        "d0-string-index",
        "const s = \"route\";\nconsole.log(s[0]);\nconsole.log(s[4]);\n",
    ),
    (
        "d0-string-methods",
        "const s = \"  Route  \";\nconsole.log(s.trim().toLowerCase());\nconsole.log(s.trim().includes(\"out\"));\nconsole.log(s.slice(2, 6));\nconsole.log(s.toUpperCase().trim());\n",
    ),
    (
        "d0-string-slice-neg",
        "const s = \"route\";\nconsole.log(s.slice(-2));\nconsole.log(s.slice(0, -1));\nconsole.log(s.slice(9).length);\n",
    ),
    (
        "d0-object-method-samename",
        "const o = {trim: function () { return \"obj\"; }};\nconsole.log(o.trim());\n",
    ),
    (
        "d0-array-methods",
        "const a = [10, 20, 30];\nconsole.log(a.push(40));\nconsole.log(a.length);\nconsole.log(a.pop());\nconsole.log(a.join(\"-\"));\nconsole.log(a.indexOf(20));\nconsole.log(a.indexOf(99));\n",
    ),
    (
        "d0-string-indexof",
        "const s = \"route\";\nconsole.log(s.indexOf(\"ut\"));\nconsole.log(s.indexOf(\"zz\"));\n",
    ),
    (
        "d0-object-push-samename",
        "const o = {push: function (x) { return x + 1; }};\nconsole.log(o.push(41));\n",
    ),
    (
        "d0-string-breadth",
        "const s = \"route\";\nconsole.log(s.charAt(0));\nconsole.log(s.charAt(99).length);\nconsole.log(s.substring(3, 1));\nconsole.log(s.substring(0 - 2, 3));\nconsole.log(s.replace(\"ut\", \"XX\"));\nconsole.log(s.replace(\"zz\", \"q\"));\n",
    ),
    (
        "d0-array-concat-flat",
        "const a = [1, 2];\nconst b = a.concat([30, 40], 50);\nconsole.log(b.length);\nconsole.log(b[3]);\nconsole.log(b[4]);\nconst c = [[1, 2], [3], 4].flat();\nconsole.log(c.length);\nconsole.log(c.join(\"-\"));\n",
    ),
    (
        "d0-nan-condition",
        "const n = 0 / 0;\nif (n) { console.log(\"then\"); } else { console.log(\"else\"); }\nlet i = 0;\nwhile (n) { i = i + 1; }\nconsole.log(i);\n",
    ),
    (
        "d0-and-values",
        "console.log(0 && 5);\nconsole.log(2 && 5);\nconsole.log(\"\" && 5);\nconsole.log(\"x\" && 5);\n",
    ),
    (
        "d0-do-while",
        "let i = 0;\ndo { i = i + 1; } while (i < 3);\nconsole.log(i);\n;;\ndebugger;\nconsole.log(\"after\");\n",
    ),
    (
        "d0-for-of-string",
        "const s = \"route\";\nfor (const c of s) { console.log(c); }\n",
    ),
    (
        "d0-switch",
        "let x = 2;\nlet r = 0;\nswitch (x) { case 1: r = 10; break; case 2: r = 20; break; default: r = 30; break; }\nconsole.log(r);\nswitch (9) { case 1: r = 1; break; default: r = 99; break; }\nconsole.log(r);\n",
    ),
    (
        "d0-for-in",
        "const a = [10, 20, 30];\nfor (const k in a) { console.log(k); }\nconsole.log(\"done\");\n",
    ),
    (
        "d0-labeled",
        "let s = 0;\nouter: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j === 1) { continue outer; } s = s + 1; } }\nconsole.log(s);\nblk: { console.log(\"in\"); break blk; console.log(\"never\"); }\nconsole.log(\"out\");\n",
    ),
    (
        "d0-for-in-object",
        "const o = {a: 1, b: 2};\nfor (const k in o) { console.log(k); }\n",
    ),
    (
        "d0-string-builtin",
        "console.log(String(42));\nconsole.log(String(1.5));\nconsole.log(\"n=\" + 42);\nconsole.log(String(true));\nconsole.log(7 + \"!\");\n",
    ),
    (
        "d0-template-literal",
        "const n = 42;\nconsole.log(`v=${n}!`);\nconsole.log(`plain`);\n",
    ),
    (
        "d0-obj-length",
        "const o = {length: 42};\nconsole.log(o.length);\nconst p = {a: 1};\nconsole.log(p.length);\nconst arr = [1, 2, 3];\nconsole.log(arr.length);\nconsole.log(\"route\".length);\n",
    ),
    (
        "d0-arg-forms",
        "function sum(a) { return a[0] + a[1]; }\nconsole.log(sum([1, 2]));\nfunction get(o) { return o.x; }\nconsole.log(get({x: 9}));\nconsole.log(true ? 1 : 2);\nconsole.log([3, 4][1]);\n",
    ),
    (
        "d0-tagged-template",
        "function tag(s, v) { return s[0] + v + s[1]; }\nconsole.log(tag`a${42}b`);\n",
    ),
    (
        "d0-nested-fn-decl",
        "function outer() {\n  function inner(x) { return x + 1; }\n  return inner(41);\n}\nconsole.log(outer());\nfunction outer2() {\n  let n = 41;\n  function inner2() { return n + 1; }\n  return inner2();\n}\nconsole.log(outer2());\n",
    ),
    (
        "d0-fn-hoist",
        "function outer() {\n  return inner() + inner2();\n  function inner() { return 20; }\n  function inner2() { return 22; }\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-nested-recursion",
        "function outer() {\n  function fact(n) { return n < 2 ? 1 : n * fact(n - 1); }\n  return fact(5);\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-nested-mutual",
        "function outer() {\n  function isEven(n) { return n === 0 ? true : isOdd(n - 1); }\n  function isOdd(n) { return n === 0 ? false : isEven(n - 1); }\n  return isEven(10);\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-mutual-cross-block",
        "function outer() {\n  let n = 7;\n  {\n    function isEven(m) { return m === 0 ? true : isOdd(m - 1); }\n    function isOdd(m) { return m === 0 ? false : isEven(m - 1); }\n    return isOdd(n);\n  }\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-counter-closure",
        "function make() {\n  let n = 0;\n  function inc() { n = n + 1; return n; }\n  return inc;\n}\nconst c = make();\nconsole.log(c());\nconsole.log(c());\n",
    ),
    (
        "d0-loop-body-cells",
        "function outer() {\n  const fs = [];\n  for (let i = 0; i < 3; i++) {\n    let j = i * 10;\n    function g() { return j; }\n    fs.push(g);\n  }\n  return fs[0]() * 100 + fs[1]() * 10 + fs[2]();\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-loop-var-cells",
        "function outer() {\n  const fs = [];\n  for (let i = 0; i < 3; i++) {\n    function g() { return i; }\n    fs.push(g);\n  }\n  return fs[0]() * 100 + fs[1]() * 10 + fs[2]();\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-loop-nested-block-cells",
        "function outer() {\n  const fs = [];\n  for (let i = 0; i < 3; i++) {\n    if (i >= 0) {\n      let j = i * 10;\n      function g() { return j; }\n      fs.push(g);\n    }\n  }\n  return fs[0]() * 100 + fs[1]() * 10 + fs[2]();\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-block-shadow",
        "let x = 1;\n{ let x = 2; console.log(x); }\nconsole.log(x);\n",
    ),
    (
        "d0-while-shared-var",
        "function outer() {\n  let n = 0;\n  const fs = [];\n  let i = 0;\n  while (i < 3) {\n    n = n + 1;\n    function g() { return n; }\n    fs.push(g);\n    i = i + 1;\n  }\n  return fs[0]() * 100 + fs[1]() * 10 + fs[2]();\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-forin-key-cells",
        "function outer() {\n  const fs = [];\n  const o = {a: 1, b: 2};\n  for (const k in o) {\n    function g() { return k; }\n    fs.push(g);\n  }\n  return fs[0]() + fs[1]();\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-param-shadow",
        "function outer(x) {\n  function inner(x) { return x + 1; }\n  return inner(41) + x;\n}\nconsole.log(outer(1));\n",
    ),
    (
        "d0-catch-shadow",
        "let e = 10;\ntry { throw 20; } catch (e) { console.log(e); }\nconsole.log(e);\n",
    ),
    (
        "d0-forof-shadow",
        "let v = \"outer\";\nfor (const v of [1, 2]) { console.log(v); }\nconsole.log(v);\n",
    ),
    (
        "d0-shadow-assign",
        "let x = 1;\n{ let x = 2; x = x + 10; console.log(x); }\nconsole.log(x);\n{ let x = 5; x++; console.log(x); }\nconsole.log(x);\n",
    ),
    (
        "d0-nested-fn-shadow",
        "function f(x) { return x + 1; }\nfunction outer() {\n  function f(x) { return x < 2 ? x : f(x - 1) + 1; }\n  return f(20);\n}\nconsole.log(outer());\nconsole.log(f(1));\n",
    ),
    (
        "d0-arrow-param-shadow",
        "let x = 5;\nconst g = (x) => x + 1;\nconsole.log(g(41));\nconsole.log(x);\n",
    ),
    (
        "d0-shadow-callee",
        "function g(x) { return x + 1; }\nfunction outer() {\n  let g = (x) => x * 10;\n  return g(4);\n}\nconsole.log(outer());\nconsole.log(g(1));\n",
    ),
    (
        "d0-rename-collision",
        "let x__s0 = 100;\nlet x = 1;\n{ let x = 2; console.log(x); console.log(x__s0); }\nconsole.log(x);\nconsole.log(x__s0);\n",
    ),
    (
        "d0-rename-collision-rev",
        "let x = 1;\n{ let x = 2; let x__s0 = 3; console.log(x); console.log(x__s0); }\nconsole.log(x);\n",
    ),
    (
        "d0-shadow-capture",
        "function outer() {\n  let n = 1;\n  {\n    let n = 2;\n    function get() { return n; }\n    console.log(get());\n    n = 3;\n    console.log(get());\n  }\n  console.log(n);\n}\nouter();\n",
    ),
    (
        "d0-arguments-obj",
        "function f(a, b) { return arguments[0] + arguments[1] + arguments.length; }\nconsole.log(f(10, 20));\n",
    ),
    (
        "d0-closure-arguments",
        "function outer() {\n  function inner(a) { return arguments.length + arguments[2]; }\n  return inner(1, 2, 3);\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-rest-params",
        "function f(a, ...rest) { return a + rest.length + rest[0] + rest[1]; }\nconsole.log(f(10, 20, 30));\nfunction h(...rest) { return rest.length; }\nconsole.log(h());\nfunction outer() {\n  function g(...xs) { return xs.length; }\n  return g(1, 2, 3, 4);\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-arguments-extras",
        "function f(a) { return arguments.length; }\nconsole.log(f(1, 2, 3, 4, 5));\n",
    ),
    (
        "d0-rest-capture",
        "function outer(...xs) {\n  function get() { return xs[1]; }\n  return get();\n}\nconsole.log(outer(10, 20, 30));\n",
    ),
    (
        "d0-spread-call",
        "function add3(a, b, c) { return a + b + c; }\nconsole.log(add3(...[1, 2, 3]));\nconsole.log(add3(0, ...[4, 5]));\n",
    ),
    (
        "d0-default-params",
        "function f(x = 10, y = x + 1) { return x + y; }\nconsole.log(f());\nconsole.log(f(1));\nconsole.log(f(1, 2));\nconsole.log(f(undefined, 5));\n",
    ),
    (
        "d0-spread-dynamic",
        "function add3(a, b, c) { return a + b + c; }\nconst xs = [1, 2];\nconsole.log(add3(0, ...xs));\nconsole.log(add3(...xs, 3));\nconst s = \"ab\";\nfunction cat3(a, b, c) { return a + b + c; }\nconsole.log(cat3(...s, \"!\"));\n",
    ),
    (
        "d0-array-spread",
        "const a = [1, ...[2, 3], 4];\nconsole.log(a[0] + a[1] + a[2] + a[3] + a.length);\nconst xs = [5, 6];\nconst b = [0, ...xs, 7];\nconsole.log(b[1] + b[2] + b[3] + b.length);\n",
    ),
    (
        "d0-spread-multi",
        "function cat5(a, b, c, d, e) { return a + b + c + d + e; }\nconst xs = [1, 2];\nconst ys = [3];\nconsole.log(cat5(...xs, ...ys, 4, 5));\nconsole.log(...[1, 2, 3]);\n",
    ),
    (
        "d0-method-spreads",
        "const a = [3];\na.push(...[1, 2]);\nconsole.log(a[0] + a[1] + a[2] + a.length);\nconsole.log(Math.max(...[1, 9, 4]));\nconst s = \"route\";\nconsole.log(s.indexOf(...[\"ou\"]));\nconsole.log([1, 2].concat(...[[3], [4]])[3]);\n",
    ),
    (
        "d0-default-order",
        "function outer() {\n  let calls = 0;\n  function g() { calls = calls + 1; return 10; }\n  function f(a = g(), b = a + 1) { return a + b + calls; }\n  return f() * 100 + f(20);\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-globals-shared",
        "let calls = 0;\nfunction g() { calls = calls + 1; return 10; }\nfunction f(a = g(), b = a + 1) { return a + b + calls; }\nconsole.log(f());\nconsole.log(f(20));\nconsole.log(calls);\n",
    ),
    (
        "d0-spread-order",
        "const log = [];\nfunction t(x) { log.push(x); return x; }\nfunction f(a, b, c) { return a + b + c; }\nconsole.log(f(t(1), ...[t(2)], t(3)));\nconsole.log(log.join(\"-\"));\n",
    ),
    (
        "d0-object-method-spread",
        "const o = {v: 0};\no.m = function (a, b) { return a * 10 + b; };\nconsole.log(o.m(...[2, 3]));\n",
    ),
    (
        "d0-global-closure-live",
        "let g = 1;\nfunction outer() {\n  function get() { return g; }\n  g = 2;\n  return get();\n}\nconsole.log(outer());\nconsole.log(g);\n",
    ),
    (
        "d0-global-capture-before-let",
        "function outer() {\n  function get() { return g; }\n  return get;\n}\nconst h = outer();\nlet g = 5;\nconsole.log(h());\n",
    ),
    (
        "d0-spread-arguments",
        "function g(a, b) { return a + b; }\nfunction f() { return g(...arguments); }\nconsole.log(f(3, 4));\n",
    ),
    (
        "d0-reference-identity",
        "function f() { return arguments === arguments; }\nconsole.log(f());\nconst a = [1];\nconsole.log(a === a);\nconsole.log(a === [1]);\nconst o = {x: 1};\nconsole.log(o === o);\nconsole.log(o !== o);\n",
    ),
    (
        "d0-nan-negzero-eq",
        "console.log(0 / 0 === 0 / 0);\nconst a = [0 / 0];\nconsole.log(a.indexOf(0 / 0));\nconsole.log(0 === -0);\nconst b = [0];\nconsole.log(b.indexOf(-0));\n",
    ),
    (
        "d0-function-identity",
        "function make() {\n  function g() { return 1; }\n  return g;\n}\nconst a = make();\nconst b = make();\nconsole.log(a === a);\nconsole.log(a === b);\nconsole.log(a !== b);\n",
    ),
    (
        "d0-constructor-new",
        "function Point(x, y) { this.x = x; this.y = y; }\nconst p = new Point(3, 4);\nconsole.log(p.x + p.y);\nconsole.log(p.x * p.y);\nfunction Counter() { this.n = 0; }\nconst c = new Counter();\nc.n = c.n + 5;\nconsole.log(c.n);\n",
    ),
    (
        "d0-array-includes",
        "const a = [1, 0 / 0, 3];\nconsole.log(a.includes(0 / 0));\nconsole.log(a.includes(3));\nconsole.log(a.includes(9));\nconsole.log(a.indexOf(0 / 0));\n",
    ),
    (
        "d0-constructor-override",
        "function F() { this.x = 1; return {y: 2}; }\nconst o = new F();\nconsole.log(o.y);\nconsole.log(o.x === undefined);\nfunction G() { this.x = 7; return 5; }\nconst g2 = new G();\nconsole.log(g2.x);\n",
    ),
    (
        "d0-arrow-this-capture",
        "function Counter() {\n  this.n = 0;\n  const inc = () => { this.n = this.n + 1; };\n  inc();\n  inc();\n}\nconst c = new Counter();\nconsole.log(c.n);\n",
    ),
    (
        "d0-method-this",
        "const o = {v: 41};\no.m = function () { return this.v + 1; };\nconsole.log(o.m());\nconsole.log(o.m());\n",
    ),
    (
        "d0-ctor-this-reads",
        "function F() { console.log(this === undefined); this.x = 3; }\nconst o = new F();\nconsole.log(o.x);\n",
    ),
    (
        "d0-array-field-reads",
        "const a = [1];\nconsole.log(a.foo);\nconsole.log(\"route\".foo);\nconsole.log(a.length);\n",
    ),
    (
        "d0-array-props",
        "const a = [10, 20];\na.foo = 99;\nconsole.log(a.foo);\nconsole.log(a[\"foo\"]);\nconsole.log(a.length);\na[\"bar\"] = 7;\nconsole.log(a.bar);\n",
    ),
    (
        "d0-json-stringify",
        "console.log(JSON.stringify({a: 1, b: [1, 2]}));\nconsole.log(JSON.stringify([1, \"x\", true, undefined]));\nconsole.log(JSON.stringify(\"hi\\n\"));\nconsole.log(JSON.stringify(undefined));\n",
    ),
    (
        "d0-array-length-assign",
        "const a = [1, 2, 3];\na.length = 1;\nconsole.log(a.length);\nconsole.log(a[1] === undefined);\na.length = 3;\nconsole.log(a.length);\nconsole.log(a[2] === undefined);\n",
    ),
    (
        "d0-arguments-props",
        "function f() { arguments.foo = 42; return arguments.foo; }\nconsole.log(f(1));\n",
    ),
    (
        "d0-json-parse",
        "const o = JSON.parse(\"{\\\"a\\\": 1, \\\"b\\\": [2, 3]}\");\nconsole.log(o.a + o.b[1]);\nconsole.log(JSON.parse(\"[1, 2]\")[0]);\nconsole.log(JSON.parse(\"null\") === null);\n",
    ),
    (
        "d0-length-compound",
        "const a = [1, 2];\na.length += 1;\nconsole.log(a.length);\nconsole.log(a[2] === undefined);\n",
    ),
    (
        "d0-member-postinc",
        "const a = [1, 2];\nconsole.log(a[0]++);\nconsole.log(a[0]);\nconst o = {n: 5};\nconsole.log(o.n++);\nconsole.log(o.n);\na.length++;\nconsole.log(a.length);\n",
    ),
    (
        "d0-stringify-indent",
        "console.log(JSON.stringify({a: 1, b: [2]}, null, 2));\nconsole.log(JSON.stringify([1, 2], null, \"--\"));\nconsole.log(JSON.stringify({a: 1, b: 2}, null, 2));\n",
    ),
    (
        "d0-incdec-forms",
        "let x = 5;\nconsole.log(++x);\nconsole.log(x++);\nconsole.log(x);\nconsole.log(--x);\nconsole.log(x--);\nconsole.log(x);\nconst o = {n: 10};\nconsole.log(++o.n);\nconsole.log(o.n--);\nconsole.log(o.n);\n",
    ),
    (
        "d0-stringify-replacer",
        "console.log(JSON.stringify({a: 1, b: 2}, (k, v) => k === \"b\" ? 99 : v));\nconsole.log(JSON.stringify({a: 1, b: 2, c: 3}, [\"a\", \"c\"]));\n",
    ),
    (
        "d0-compound-ops",
        "let x = 2;\nx **= 3;\nconsole.log(x);\nx <<= 1;\nconsole.log(x);\nx &= 12;\nconsole.log(x);\nx |= 3;\nconsole.log(x);\nx ^= 5;\nconsole.log(x);\nx %= 4;\nconsole.log(x);\nconsole.log(2 ** 10);\n",
    ),
    (
        "d0-logical-assign",
        "let a = 0;\na ||= 5;\nconsole.log(a);\na &&= 7;\nconsole.log(a);\nlet b = undefined;\nb ??= 9;\nconsole.log(b);\nlet c = 3;\nc ??= 9;\nconsole.log(c);\nconst o = {n: 0};\no.n ||= 4;\nconsole.log(o.n);\n",
    ),
    (
        "d0-replacer-state",
        "let calls = 0;\nconsole.log(JSON.stringify({a: 1}, (k, v) => { calls = calls + 1; return v; }));\nconsole.log(calls);\n",
    ),
    (
        "d0-delete-op",
        "const o = {a: 1, b: 2};\nconsole.log(delete o.a);\nconsole.log(o.a === undefined);\nconsole.log(o.b);\nconst arr = [1, 2];\ndelete arr[0];\nconsole.log(arr[0] === undefined);\nconsole.log(arr.length);\n",
    ),
    (
        "d0-compound-single-eval",
        "let calls = 0;\nconst holder = {n: 1};\nfunction obj() { calls = calls + 1; return holder; }\nobj().n += 5;\nconsole.log(calls);\nconsole.log(holder.n);\n",
    ),
    (
        "d0-global-compound",
        "let g = 1;\ng += 5;\nconsole.log(g);\ng **= 2;\nconsole.log(g);\n",
    ),
    (
        "d0-shift-mask",
        "console.log(1 << 33);\nconsole.log(256 >> 33);\nconsole.log(-1 >>> 33);\n",
    ),
    (
        "d0-bitwise-coerce",
        "console.log(\"12\" | 0);\nconsole.log(\"0x10\" | 0);\nconsole.log([5] | 0);\nconsole.log([1, 2] | 0);\nconsole.log(undefined | 0);\nconsole.log(\"\" | 0);\nconsole.log(1 << -1);\nconsole.log(1 << 1.5);\nconsole.log(8 >> -1);\n",
    ),
    (
        "d0-assign-expr",
        "let x = 1;\nconsole.log(x = 42);\nconsole.log(x);\nconsole.log(x += 8);\nconsole.log(x &&= 7);\nconsole.log(x ||= 9);\nlet y = undefined;\nconsole.log(y ??= 3);\nconst o = {n: 1};\nconsole.log(o.n = 5);\nconsole.log(o.n);\n",
    ),
    (
        "d0-logical-assign-expr",
        "let a = 0;\nconsole.log(a ||= 5);\nconsole.log(a &&= 7);\nlet b = undefined;\nconsole.log(b ??= 9);\nlet calls = 0;\nconst holder = {n: 0};\nfunction obj() { calls = calls + 1; return holder; }\nconsole.log(obj().n ||= 4);\nconsole.log(calls);\nconsole.log(holder.n);\n",
    ),
    (
        "d0-typeof",
        "console.log(typeof 1);\nconsole.log(typeof \"s\");\nconsole.log(typeof true);\nconsole.log(typeof undefined);\nconsole.log(typeof null);\nconsole.log(typeof [1]);\nconst o = {};\nconsole.log(typeof o);\nfunction f() {}\nconsole.log(typeof f);\n",
    ),
    (
        "d0-typeof-captured-null",
        "function outer() {\n  let x = null;\n  function get() { return typeof x; }\n  return get();\n}\nconsole.log(outer());\n",
    ),
    (
        "d0-object-is",
        "console.log(Object.is(0 / 0, 0 / 0));\nconsole.log(Object.is(0, -0));\nconsole.log(Object.is(0, 0));\nconsole.log(Object.is(\"a\", \"a\"));\nconsole.log(Object.is(null, undefined));\n",
    ),
    (
        "d0-typeof-merge",
        "console.log(typeof (5 && true));\nconsole.log(typeof (0 && true));\nconsole.log(typeof (\"\" && 1));\n",
    ),
    (
        "d0-nested-store",
        "const m = [[1, 2], [3, 4]];\nm[1][0] = 9;\nconsole.log(m[1][0]);\nconsole.log(m[0][1]);\n",
    ),
    (
        "d0-obj-param-mutate",
        "function bump(o) { o.x = o.x + 1; }\nconst o = {x: 41};\nbump(o);\nconsole.log(o.x);\n",
    ),
    (
        "d0-union-local-void",
        "function f() { let x = undefined; x = 5; return x; }\nconsole.log(f());\n",
    ),
    (
        "d0-union-local-null",
        "function f() { let o = null; o = {x: 1}; return o.x; }\nconsole.log(f());\n",
    ),
    (
        "d0-array-assign",
        "const a = [1, 2, 3];\na[1] = 20;\nconsole.log(a[0] + a[1] + a[2]);\n",
    ),
    // Batch FO wedge: constructs the competitor rejects outright
    // (eval / new Function / prototype mutation) run in D0 with
    // byte-parity vs Node. `with` is excluded: strict modules
    // (Node .mjs and anagama alike) reject it — pinned as Err in
    // anagama-syntax tests instead.
    (
        "d0-eval-expr",
        "console.log(eval(\"1+2\"));\nlet x = 10;\nconsole.log(eval(\"x+5\"));\n",
    ),
    ("d0-eval-nonstring", "console.log(eval(5));\n"),
    (
        "d0-function-ctor-new",
        "const f = new Function(\"x\", \"return x+1;\");\nconsole.log(f(41));\n",
    ),
    (
        "d0-function-ctor-call",
        "const f = Function(\"x\", \"return x+1;\");\nconsole.log(f(41));\nconsole.log(Function(\"return 7;\")());\n",
    ),
    (
        "d0-function-ctor-nested-with",
        "const t = Function([\"obj\"], \"obj || (obj = {});\\nvar __t, __p = '';\\nwith (obj) {\\n__p += 'hello ' + ((__t = ( user )) == null ? '' : __t) + '!';\\n}\\nreturn __p\\n\");\nconsole.log(t({ user: 'fred' }));\nconsole.log(t({ user: 'barney' }));\n",
    ),
    (
        "d0-function-ctor-nested-closure",
        "const add = Function(\"n\", \"return function(x) { return x + n; };\")(40);\nconsole.log(add(2));\nconst render = Function([\"data\"], \"var out = '';\\nwith (data) { out += '<' + name + '>'; }\\nvar inner = function(s) { return s + '!'; };\\nreturn inner(out);\");\nconsole.log(render({ name: 'fred' }));\n",
    ),
    (
        "d0-eval-nested-function-expr",
        "console.log(eval(\"(function(x) { return x + 1; })(41)\"));\nconsole.log(eval(\"((a) => (b) => a + b)(20)(22)\"));\n",
    ),
    (
        "d0-proto-inherit",
        "function F() {}\nF.prototype.greet = \"hi\";\nconsole.log(new F().greet);\n",
    ),
    (
        "d0-proto-shadow-and-fn-props",
        "function F() { this.x = 5; }\nF.prototype.y = 9;\nconst o = new F();\nconsole.log(o.x);\nconsole.log(o.y);\no.y = 1;\nconsole.log(o.y);\nconsole.log(new F().y);\nF.extra = 3;\nconsole.log(F.extra);\n",
    ),
    (
        "d0-null-falsy",
        "if (null) { console.log(1); } else { console.log(0); }\nconsole.log(null ? 1 : 2);\n",
    ),
    (
        "d0-promise-ordering",
        "console.log(\"sync1\");\nPromise.resolve(41).then((v) => { console.log(v + 1); });\nconsole.log(\"sync2\");\n",
    ),
    (
        "d0-promise-all-race",
        "Promise.all([Promise.resolve(1), 2, Promise.resolve(3)]).then((vals) => { console.log(vals.join(\",\")); });\nPromise.race([Promise.resolve(\"fast\"), Promise.resolve(\"slow\")]).then((v) => { console.log(v); });\nPromise.reject(new Error(\"boom\")).catch((e) => { console.log(e.message); });\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-async-straightline",
        "async function get42() { return 42; }\nasync function main2() { const v = await get42(); console.log(v); const w = await Promise.resolve(1); console.log(w); }\nmain2();\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-instanceof",
        "function F() {}\nconst o = new F();\nconsole.log(o instanceof F);\nconsole.log(o instanceof Object);\nconsole.log({} instanceof F);\nconsole.log(5 instanceof F);\n",
    ),
    (
        "d0-async-loops",
        "async function main2() { let i = 0; while (i < 3) { await Promise.resolve(i); i = i + 1; } console.log(i); for (let j = 0; j < 2; j++) { await Promise.resolve(j); console.log(j); } console.log(\"done\"); }\nmain2();\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-async-try",
        "async function main2() { try { const v = await Promise.reject(41); console.log(v); } catch (e) { const w = await Promise.resolve(9); console.log(w); console.log(e); } console.log(\"after\"); }\nmain2();\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-regexp-lastindex",
        "const re = /[0-9]+/g;\nconsole.log(re.lastIndex);\nlet m = re.exec(\"a1bb22\");\nconsole.log(m[0] + \":\" + m.index + \":\" + re.lastIndex);\nm = re.exec(\"a1bb22\");\nconsole.log(m[0] + \":\" + m.index + \":\" + re.lastIndex);\nm = re.exec(\"a1bb22\");\nconsole.log(m === null);\nconsole.log(re.lastIndex);\n",
    ),
    (
        "d0-codepoint",
        "console.log(\"A\".codePointAt(0));\nconsole.log(\"\\u{1F600}\".codePointAt(0));\nconsole.log(\"\\u{1F600}\".codePointAt(1));\nconsole.log(\"\\u{1F600}\".codePointAt(2));\nconsole.log(String.fromCodePoint(65));\nconsole.log(String.fromCodePoint(0x1F600));\nconsole.log(String.fromCodePoint(72, 105));\n",
    ),
    (
        // Lone halves are unrepresentable (UTF-8-backed scalars), but
        // charCodeAt/codePointAt are exact on both units of a stored
        // pair; pinned numerically against Node so all tiers agree.
        "d0-utf16-lone-surrogate-numeric",
        "const s = \"\\u{1F600}\";\nconsole.log(s.charCodeAt(0) === 55357 ? 1 : 0);\nconsole.log(s.charCodeAt(1) === 56832 ? 1 : 0);\nconsole.log(s.codePointAt(0) === 128512 ? 1 : 0);\nconsole.log(s.codePointAt(1) === 56832 ? 1 : 0);\n",
    ),
    (
        "d0-accessors",
        "const o = { _x: 21, get x() { return this._x; }, set x(v) { this._x = v * 2; }, get dbl() { return this.x * 2; }, get only() { return 7; } };\nconsole.log(o.x);\no.x = 10;\nconsole.log(o.x);\nconsole.log(o.dbl);\nconsole.log(o.only);\nconst base = { get v() { return this._v; }, set v(x) { this._v = x; } };\nconst child = Object.create(base);\nchild.v = 33;\nconsole.log(child.v);\nconsole.log(Object.prototype.hasOwnProperty.call(child, \"_v\"));\nconst guarded = { _x: 0, get x() { return this._x; }, set x(v) { if (v < 0) { throw new Error(\"neg\"); } this._x = v; } };\ntry { guarded.x = -1; console.log(\"no\"); } catch (e) { console.log(\"caught \" + e.message); }\nguarded.x = 5;\nconsole.log(guarded.x);\n",
    ),
    (
        "d0-switch-if-break",
        "let x = 2;\nswitch (x) { case 1: console.log(\"one\"); break; case 2: if (x === 2) { console.log(\"two\"); break; } console.log(\"unreachable\"); case 3: console.log(\"three\"); break; default: console.log(\"other\"); }\nconsole.log(\"done\");\nlet y = 5;\nswitch (y) { case 5: if (y === 9) { break; } console.log(\"five\"); case 6: console.log(\"six\"); break; default: console.log(\"bad\"); }\n",
    ),
    (
        "d0-async-switch",
        "async function main2() { switch (2) { case 1: console.log(\"one\"); break; case 2: { const v = await Promise.resolve(41); console.log(v + 1); break; } default: console.log(\"other\"); break; } console.log(\"done\"); switch (1) { case 1: console.log(\"fall\"); case 2: { const w = await Promise.resolve(7); console.log(w); break; } default: console.log(\"bad\"); break; } }\nmain2();\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-async-loop-break",
        "async function main2() { let i = 0; while (i < 10) { await Promise.resolve(i); i = i + 1; if (i === 2) { continue; } if (i === 4) { break; } console.log(i); } console.log(i); for (let j = 0; j < 5; j++) { if (j === 1) { await Promise.resolve(0); continue; } if (j === 3) { break; } console.log(j); } console.log(\"done\"); }\nmain2();\n",
    ),
    (
        "d0-async-forof",
        "async function main2() { let s = 0; for (const v of [10, 20, 30]) { s = s + v; await Promise.resolve(v); console.log(v); } console.log(s); console.log(\"done\"); }\nmain2();\nconsole.log(\"sync\");\n",
    ),
    (
        // PAH54: async bodies keep the iterator-protocol for-of desugar
        // (try/finally is now segmentable), so `break` runs
        // IteratorClose. Node: after the break on the first item, the
        // array iterator's return() leaves index 1, so the spread is
        // "2" (not "1,2"); the full loop is "1,2".
        "d0-async-forof-iterator-close",
        "async function f(){ const out=[]; for (const x of [1,2]) { await 0; out.push(x); } return out; }\nf().then(v=>console.log(v.join(\",\")));\nasync function g(){ var it=[1,2].values(); for (var x of it) { await 0; break; } return [...it].join(\",\"); }\ng().then(v=>console.log(v));\n",
    ),
    (
        // PAH54: await inside try/finally. Serialized so the assertions
        // do not depend on cross-promise interleaving. Node:
        // abfg|t2:x|af|afg|t5:fin|closed:boom - the finalizer runs on
        // normal completion (t), throw (t2), a sync finalizer (t3), an
        // awaited finalizer after a sync body (t4), a throwing finalizer
        // overrides the try result (t5), and for-of closes the iterator
        // when the awaited body throws (g4).
        "d0-async-try-finally",
        "async function t(){ let log=\"\"; try { log+=\"a\"; await 0; log+=\"b\"; } finally { log+=\"f\"; await 0; log+=\"g\"; } return log; }\nasync function t2(){ let log=\"\"; try { log+=\"a\"; await 0; throw new Error(\"x\"); } finally { log+=\"f\"; await 0; log+=\"g\"; } }\nasync function t3(){ let log=\"\"; try { log+=\"a\"; await 0; } finally { log+=\"f\"; } return log; }\nasync function t4(){ let log=\"\"; try { log+=\"a\"; } finally { log+=\"f\"; await 0; log+=\"g\"; } return log; }\nasync function t5(){ let log=\"\"; try { log+=\"a\"; await 0; } finally { log+=\"f\"; await 0; throw new Error(\"fin\"); } }\nasync function g4(){ var log=\"\"; var it={ i:0, next(){this.i++; return {value:this.i,done:false};}, return(){log+=\"closed\"; return {done:true};}, [Symbol.iterator](){return this;} }; try { for (var x of it) { await 0; throw new Error(\"boom\"); } } catch(e) { log += \":\"+e.message; } return log; }\nasync function seq(){ const results = []; results.push(await t()); try { await t2(); } catch(e) { results.push(\"t2:\"+e.message); } results.push(await t3()); results.push(await t4()); try { await t5(); } catch(e) { results.push(\"t5:\"+e.message); } results.push(await g4()); console.log(results.join(\"|\")); }\nseq();\n",
    ),
    (
        // PAH57: return plumbing through awaited segments. Node:
        // t1fin, 1, 2, t3:x, t4fin, 1 - finally runs on return, a
        // finally return overrides, a catch return works, and a
        // try/catch/finally return keeps the finally.
        "d0-async-return-try-finally",
        "async function t1(){ try { await 0; return 1; } finally { console.log(\"t1fin\"); } }\nasync function t2(){ try { await 0; return 1; } finally { return 2; } }\nasync function t3(){ try { await 0; throw new Error(\"x\"); } catch(err) { await 0; return \"t3:\"+err.message; } }\nasync function t4(){ try { await 0; return 1; } catch(err) { return 9; } finally { await 0; console.log(\"t4fin\"); } }\nasync function seq(){ console.log(await t1()); console.log(await t2()); console.log(await t3()); console.log(await t4()); }\nseq();\n",
    ),
    (
        // PAH57: return from an awaited for-of body closes the
        // iterator; return from awaited while/for bodies stops the
        // recursive loop arrow. Node: r closed1 / w3 / f2.
        "d0-async-return-loops",
        "var log=\"\";\nvar it={ i:0, next(){this.i++; return {value:this.i,done:this.i>3};}, return(){log+=\"closed\"+this.i; return {done:true};}, [Symbol.iterator](){return this;} };\nasync function f(){ for (var x of it) { await 0; return \"r\"; } }\nasync function w(){ var i=0; while (i<5) { await 0; i++; if (i===3) return \"w\"+i; } return \"end\"; }\nasync function fo(){ for (var j=0; j<5; j++) { await 0; if (j===2) return \"f\"+j; } return \"end\"; }\nasync function seq(){ console.log(await f(), log); console.log(await w()); console.log(await fo()); }\nseq();\n",
    ),
    (
        "d0-map-set",
        "const m = new Map([[\"a\", 1], [\"b\", 2]]);\nconsole.log(m.get(\"b\"));\nconsole.log(m.size);\nm.set(\"a\", 9);\nconsole.log(m.get(\"a\"));\nconsole.log(m.delete(\"b\"));\nconsole.log(m.has(\"b\"));\nconst s = new Set([1, 1, 2, 3]);\nconsole.log(s.size);\nconsole.log(s.has(2));\ns.add(4);\nconsole.log(s.size);\nfor (const v of s) { console.log(v); }\nm.forEach((v, k) => { console.log(k + \"=\" + v); });\nconsole.log(m instanceof Map);\nconsole.log(s instanceof Set);\n",
    ),
    (
        "d0-timers",
        "console.log(typeof setTimeout);\nsetTimeout(() => { console.log(\"t50\"); }, 50);\nsetTimeout(() => { console.log(\"t0\"); }, 0);\nPromise.resolve().then(() => console.log(\"micro\"));\nconsole.log(\"sync\");\nconst id = setTimeout(() => { console.log(\"never\"); }, 10);\nclearTimeout(id);\nlet n = 0;\nconst iv = setInterval(() => { n = n + 1; console.log(\"iv\" + n); if (n >= 3) { clearInterval(iv); } }, 100);\nsetTimeout((x) => { console.log(\"arg\" + x); }, 20, 7);\n",
    ),
    (
        "d0-array-prim",
        "console.log(1 + 2 + [3]);\nconsole.log([1, 2] + [3]);\nconsole.log([] + []);\nconsole.log([3] * 2);\nconsole.log([10] - 1);\nconsole.log([10] < [2]);\nconsole.log([3] == 3);\nconsole.log([1, 2] == \"1,2\");\nconsole.log([null] + \"x\");\nconsole.log(1 + {});\nconsole.log(typeof (1 + {}));\n",
    ),
    (
        "d0-neg-index",
        "const a = [10, 20, 30];\na[-1] = 99;\nconsole.log(a[0] + \",\" + a[1] + \",\" + a.length);\nconsole.log(a[-1]);\nconsole.log(a[-2]);\na[1.5] = 7;\nconsole.log(a[1.5] + \",\" + a.length);\nconst b = [1, 2];\nb[true] = 5;\nconsole.log(b[1] + \",\" + b.length + \",\" + b[true]);\nconsole.log([1, 2, 3][-1]);\n",
    ),
    (
        "d0-async-syncprefix",
        "async function f() { console.log(\"seg0\"); await 1; console.log(\"seg1\"); }\nf();\nconsole.log(\"after\");\nqueueMicrotask(() => console.log(\"qm\"));\n",
    ),
    (
        // Each await costs exactly one microtask (a reaction on the
        // awaited value), so a second await in the same function stays
        // ahead of independent .then chains queued later. Node:
        // f1 sync f2 t1 f3 t2
        "d0-async-await-tick-order",
        "async function f() { console.log(\"f1\"); await Promise.resolve(); console.log(\"f2\"); await 0; console.log(\"f3\"); }\nf(); Promise.resolve().then(() => console.log(\"t1\")).then(() => console.log(\"t2\"));\nconsole.log(\"sync\");\n",
    ),
    (
        // An async function's promise settles when its return executes:
        // callbacks registered on it queue before later independent
        // .then chains. Node: B C D
        "d0-async-return-tick",
        "async function inner() { return 1; }\nconst p = inner();\np.then(() => console.log(\"B\"));\nPromise.resolve().then(() => console.log(\"C\")).then(() => console.log(\"D\"));\n",
    ),
    (
        // A loop's exit continuation runs in the same microtask as its
        // last body continuation, ahead of independent .then chains.
        "d0-async-loop-exit-tick",
        "async function f() { for (let i = 0; i < 2; i++) { await 0; console.log(\"b\" + i); } console.log(\"done\"); }\nf(); Promise.resolve().then(() => console.log(\"t1\")).then(() => console.log(\"t2\")).then(() => console.log(\"t3\"));\n",
    ),
    (
        "d0-async-while-exit-tick",
        "async function f() { let i = 0; while (i < 2) { await 0; console.log(\"b\" + i); i++; } console.log(\"done\"); }\nf(); Promise.resolve().then(() => console.log(\"t1\")).then(() => console.log(\"t2\")).then(() => console.log(\"t3\"));\n",
    ),
    (
        // A function declaration at the top level of an async body is
        // initialized at scope entry even when it sits in a later
        // segment. Node: function 1 done
        "d0-async-fn-decl-hoisting",
        "async function f() { console.log(typeof g); await 0; function g() { return 1; } console.log(g()); }\nf().then(() => console.log(\"done\"));\n",
    ),
    (
        // A lexical binding shared across async segments stays in its
        // TDZ until its declaring segment runs. Node: ReferenceError 1 done
        "d0-async-tdz-read",
        "async function f() { try { console.log(x); } catch (e) { console.log(e.name); } await 0; let x = 1; console.log(x); }\nf().then(() => console.log(\"done\"));\n",
    ),
    (
        // typeof on a later-declared let keeps TDZ (function bodies
        // predeclare their declarators); var still reads as undefined.
        // Node: ReferenceError 1 undefined
        "d0-typeof-tdz-vs-var",
        "function f() { try { console.log(typeof x); } catch (e) { console.log(e.name); } let x = 1; console.log(x); console.log(typeof v); var v = 2; }\nf();\n",
    ),
    (
        // v-flag set notation: nested classes with && and -- (and a
        // plain nested union). Node: a-- a-- true false ---
        "d0-regexp-v-set-notation",
        "console.log(\"abc\".replace(/[[a-z]&&[^aeiou]]/gv, \"-\"));\nconsole.log(\"abc\".replace(/[[a-z]--[aeiou]]/gv, \"-\"));\nconsole.log(/[\\p{ASCII}&&\\p{Letter}]/v.test(\"A\"), /[\\p{ASCII}&&\\p{Letter}]/v.test(\"1\"));\nconsole.log(\"abc\".replace(/[[ab]c]/gv, \"-\"));\n",
    ),
    (
        // v-flag \q{...} string disjunction (a class of strings lowers to
        // an alternation). Node: - - x / -- / -c
        "d0-regexp-v-string-class",
        "console.log(\"ab cd x\".replace(/[\\q{ab|cd}]/gv, \"-\"));\nconsole.log(\"ab\".replace(/[\\q{a|b}]*/gv, \"-\"));\nconsole.log(\"abc\".replace(/[\\q{ab|cd}]+/gv, \"-\"));\nconsole.log(\"ab x\".replace(/[\\q{ab}x]/gv, \"-\"));\nconsole.log(\"bc\".match(/[b\\q{bc}]/v)[0]);\n",
    ),
    (
        // await in the RHS of a super logical assignment: the desugared
        // IIFE body is async-desugared too. Node: v9
        "d0-super-logical-assign-await",
        "class A { get x() { return this._x || 0; } set x(v) { this._x = v; } }\nclass B extends A { async m() { super.x ||= await Promise.resolve(9); return this._x; } }\nnew B().m().then(v => console.log(\"v\" + v));\n",
    ),
    (
        // Function.prototype bootstraps fully even when a function is
        // created first, and functions inherit through it: computed
        // symbol reads, `in`, and method identity.
        // Node: function function true false true true
        "d0-function-proto-inherit",
        "function H() {}\nconsole.log(typeof H[Symbol.hasInstance]);\nconsole.log(typeof Function.prototype[Symbol.hasInstance]);\nconsole.log(\"prototype\" in H, \"nope\" in H);\nconsole.log(H.call === Function.prototype.call);\nconsole.log(Object.getPrototypeOf(H) === Function.prototype);\n",
    ),
    (
        // Intrinsic bootstrap: Object.prototype is the root (null
        // prototype) and Function.prototype is a callable function
        // object inheriting from it. Node: function true true true 0
        "d0-intrinsic-prototype-bootstrap",
        "console.log(typeof Function.prototype, Object.getPrototypeOf(Object.prototype) === null, Object.getPrototypeOf({}) === Object.prototype, Object.getPrototypeOf(Function.prototype) === Object.prototype, Function.prototype.length);\n",
    ),
    (
        // Legacy caller/arguments accessors: module (strict) functions
        // and arrows throw; the descriptor is configurable,
        // non-enumerable with a getter. Node: G:TypeError arrow:TypeError
        // proto:TypeError true false function
        "d0-function-caller-arguments",
        "function G() {}\ntry { console.log(G.caller); } catch (e) { console.log(\"G:\" + e.name); }\nconst arrow = () => 1;\ntry { console.log(arrow.caller); } catch (e) { console.log(\"arrow:\" + e.name); }\ntry { console.log(Function.prototype.arguments); } catch (e) { console.log(\"proto:\" + e.name); }\nconst d = Object.getOwnPropertyDescriptor(Function.prototype, \"caller\");\nconsole.log(d.configurable, d.enumerable, typeof d.get);\n",
    ),
    (
        // for-in over a function walks Function.prototype, and own
        // properties on function objects are deletable. Node: foo / 0
        "d0-function-forin-delete",
        "Function.prototype.foo = 1;\nfunction G() {}\nconst ks = [];\nfor (const k in G) ks.push(k);\nconsole.log(ks.sort().join(\",\"));\ndelete Function.prototype.foo;\nconst ks2 = [];\nfor (const k in G) ks2.push(k);\nconsole.log(ks2.length);\n",
    ),
    (
        // String wrapper objects forward String.prototype methods, RegExp
        // test/subject coercion is ToString (symbols throw), and a
        // canonical index string deletes an array element.
        // Node: abc AxC / true / sym:TypeError / true [null,2,3]
        "d0-string-wrapper-and-index-delete",
        "const s = new String(\"AbC\");\nconsole.log(s.toLowerCase(), s.replace(\"b\", \"x\"));\nconsole.log(/C/.test(s));\ntry { console.log(/x/.test(Symbol(\"x\"))); } catch (e) { console.log(\"sym:\" + e.name); }\nconst a = [1, 2, 3];\nconst k = \"0\";\nconsole.log(delete a[k], JSON.stringify(a));\n",
    ),
    (
        // String.prototype.replace with a RegExp pattern and a string
        // replacement: g flag, $&, $n, $<name>, empty matches.
        // Node: aXcaXc / a[b]c / ba / yx / --
        "d0-regexp-replace",
        "console.log(\"abcabc\".replace(/b/g, \"X\"));\nconsole.log(\"abc\".replace(/b/, \"[$&]\"));\nconsole.log(\"ab\".replace(/(a)(b)/, \"$2$1\"));\nconsole.log(\"x-y\".replace(/(?<l>x)-(?<r>y)/, \"$<r>$<l>\"));\nconsole.log(\"aaa\".replace(/a*/g, \"-\"));\nconsole.log(\"a1b2\".replace(/([a-z])(\\d)/g, (m, l, d) => l.toUpperCase() + d));\ntry { \"a\".replace(/a/, () => { throw new Error(\"boom\"); }); } catch (e) { console.log(\"caught \" + e.message); }\n",
    ),
    (
        // String.prototype.concat (also routed through the array method
        // arm) and localeCompare's code-point order.
        // Node: -1 1 0 / abcdef x1true
        "d0-string-concat-locale",
        "console.log(\"a\".localeCompare(\"b\"), \"b\".localeCompare(\"a\"), \"a\".localeCompare(\"a\"));\nconsole.log(\"ab\".concat(\"cd\", \"ef\"), \"x\".concat(1, true));\n",
    ),
    (
        // v-flag set operations with property escapes in the backtracking
        // engine (a backreference/look-ahead forces it).
        // Node: -1 -2 / abc / -1 / ab
        "d0-regexp-v-set-props-bt",
        "console.log(\"a1 b2\".replace(/([\\p{ASCII}&&\\p{Letter}])\\1?/gv, \"-\"));\nconsole.log(\"abc\".replace(/([[a-c]--\\p{Lowercase}])(?=.)/gv, \"-\"));\nconsole.log(\"A1\".replace(/([\\p{Letter}--[a-z]])(?=.)/gv, \"-\"));\nconsole.log(\"ab\".replace(/([\\p{ASCII}--\\p{Letter}])(?=.)/gv, \"-\"));\n",
    ),
    (
        // Reflect.get and a proxy's default get walk a function's
        // implicit prototype. Node: true true
        "d0-function-proxy-get-identity",
        "function F() {}\nconst s = new Proxy(F, {});\nconsole.log(s[Symbol.hasInstance] === Function.prototype[Symbol.hasInstance]);\nconsole.log(Reflect.get(F, Symbol.hasInstance) === Function.prototype[Symbol.hasInstance]);\n",
    ),
    (
        // A break out of a loop with an inlined rest resolves the function
        // promise in the same continuation. Node: after0 / t1 / res0 / t2
        "d0-async-break-exit-tick",
        "async function f() { let n = 0; outer: for (let i = 0; i < 3; i++) { await 0; for (let j = 0; j < 3; j++) { if (j === 1) break outer; } n++; } console.log(\"after\" + n); return n; }\nf().then(v => console.log(\"res\" + v)); Promise.resolve().then(() => console.log(\"t1\")).then(() => console.log(\"t2\"));\n",
    ),
    (
        // Awaited for-in visits keys live: a key deleted before it is
        // reached is skipped; string-index enumeration is unchanged.
        // Node: ac / 012
        "d0-async-forin-live",
        "async function f() { const o = { a: 1, b: 2, c: 3 }; let s = \"\"; for (const k in o) { await 0; if (k === \"a\") delete o.b; s += k; } return s; }\nf().then(v => console.log(v));\nasync function g() { let s = \"\"; for (const ch in \"xyz\") { await 0; s += ch; } return s; }\ng().then(v => console.log(v));\n",
    ),
    (
        // Async generators: for-await consumption, manual next() promises
        // and the return value. Node: v1 / v2 / 1 false / 2 false / end true / undefined true
        "d0-async-generators",
        "async function* g() { yield 1; await 0; yield 2; return \"end\"; }\nasync function main2() {\n  for await (const v of g()) console.log(\"v\" + v);\n  const it = g();\n  const a = await it.next(); console.log(a.value, a.done);\n  const b = await it.next(); console.log(b.value, b.done);\n  const c = await it.next(); console.log(c.value, c.done);\n  const d = await it.next(); console.log(d.value, d.done);\n}\nmain2();\n",
    ),
    (
        // for await...of: sync iterables (values awaited, promises unwrapped),
        // async iterables, destructuring, break closing the iterator and
        // error propagation. Node: 123 / 10,20, / closed / a 1 / b 2 / caught boom
        "d0-for-await-of",
        "async function main2() {\n  let s = \"\";\n  for await (const x of [1, Promise.resolve(2), 3]) s += x;\n  console.log(s);\n  const ai = { i: 0, [Symbol.asyncIterator]() { return this; }, next() { this.i++; return Promise.resolve(this.i <= 2 ? { value: this.i * 10, done: false } : { done: true }); }, return() { console.log(\"closed\"); return Promise.resolve({ done: true }); } };\n  let t = \"\";\n  for await (const v of ai) t += v + \",\";\n  console.log(t);\n  for await (const x of ai) { break; }\n  for await (const [k, v] of [[\"a\", 1], [\"b\", 2]]) console.log(k, v);\n  try { for await (const z of [1]) { throw new Error(\"boom\"); } } catch (e) { console.log(\"caught \" + e.message); }\n}\nmain2();\n",
    ),
    (
        // Async generator return/throw before the first next() runs the
        // body: return() awaits its argument, throw() rejects untouched.
        // Node-compared.
        "d0-async-gen-return-before-next",
        "async function* g() { try { console.log(\"body\"); yield 1; } finally { console.log(\"fin\"); } }\nasync function main2() {\n  const it = g();\n  const r = await it.return(Promise.resolve(42)); console.log(JSON.stringify(r));\n  console.log(JSON.stringify(await it.next()));\n  try { await it.throw(new Error(\"t\")); } catch (e) { console.log(\"throw \" + e.message); }\n  const it2 = (async function* () { console.log(\"never\"); yield 1; })();\n  try { await it2.throw(new Error(\"pre\")); } catch (e) { console.log(\"pre \" + e.message); }\n  console.log(JSON.stringify(await it2.next()));\n}\nmain2();\n",
    ),
    (
        // yield awaits its value (AsyncGeneratorYield): a rejected value
        // throws at the yield expression and can be caught, a thenable
        // resolves before the request settles.
        "d0-async-gen-yield-await",
        "async function* g() { try { yield Promise.reject(new Error(\"yv\")); } catch (e) { console.log(\"caught \" + e.message); yield Promise.resolve(7); } yield { then(r) { r(8); } }; return Promise.resolve(9); }\nasync function main2() {\n  const it = g();\n  console.log(JSON.stringify(await it.next()));\n  console.log(JSON.stringify(await it.next()));\n  console.log(JSON.stringify(await it.next()));\n}\nmain2();\n",
    ),
    (
        // return values are awaited: it.return(promise), the body's
        // return promise, a finally override and return after completion.
        "d0-async-gen-return-thenable",
        "async function* g1() { yield 1; }\nasync function* g2() { return Promise.resolve(5); }\nasync function* g3() { try { yield 1; } finally { return Promise.resolve(6); } }\nasync function main2() {\n  const a = g1(); console.log(JSON.stringify(await a.next()));\n  console.log(JSON.stringify(await a.return(Promise.resolve(8))));\n  console.log(JSON.stringify(await a.return(Promise.resolve(9))));\n  console.log(JSON.stringify(await g2().next()));\n  const c = g3(); await c.next(); console.log(JSON.stringify(await c.return(2)));\n}\nmain2();\n",
    ),
    (
        // Queued requests settle one at a time in order: an awaited
        // return pauses a queued throw until it resolves.
        "d0-async-gen-queue-order",
        "async function* g() { return 1; }\nasync function main2() {\n  const it = g();\n  const p1 = it.next(); const p2 = it.next(); const p3 = it.return(Promise.resolve(9)); const p4 = it.throw(new Error(\"E\"));\n  const out = [];\n  await Promise.all([\n    p1.then(v => out.push(\"p1:\" + JSON.stringify(v))),\n    p2.then(v => out.push(\"p2:\" + JSON.stringify(v))),\n    p3.then(v => out.push(\"p3:\" + JSON.stringify(v))),\n    p4.then(v => out.push(\"p4:\" + JSON.stringify(v)), e => out.push(\"p4e:\" + e.message)),\n  ]);\n  console.log(out.join(\" \"));\n}\nmain2();\n",
    ),
    (
        // A rejection thrown at an await inside an async generator runs
        // finally, rejects the pending request and completes the
        // generator; the next request resolves done without extra ticks
        // ahead of request order.
        "d0-async-gen-await-throw-order",
        "async function* g() { try { yield 1; await Promise.reject(new Error(\"boom\")); yield 5; } finally { console.log(\"fin\"); } }\nasync function main2() {\n  const it = g();\n  const p1 = it.next(); const p2 = it.next();\n  console.log(JSON.stringify(await p1));\n  try { await p2; } catch (e) { console.log(\"p2rej \" + e.message); }\n  console.log(JSON.stringify(await it.next()));\n}\nmain2();\n",
    ),
    (
        // Reentrant next() from inside the body queues behind the
        // current request instead of corrupting the generator.
        "d0-async-gen-reentrancy",
        "let it;\nasync function* g() {\n  console.log(\"start\");\n  const inner = it.next();\n  console.log(\"inner queued\");\n  yield 1;\n  console.log(\"after1\");\n  yield 2;\n  console.log(\"inner:\" + JSON.stringify(await inner));\n}\nasync function main2() {\n  it = g();\n  console.log(JSON.stringify(await it.next()));\n  console.log(JSON.stringify(await it.next()));\n  console.log(JSON.stringify(await it.next()));\n}\nmain2();\n",
    ),
    (
        // for-await edge errors: a non-callable @@asyncIterator is a
        // TypeError (no fallback), a non-object next() result is a
        // TypeError for sync and async iterators, a non-object return()
        // result is a TypeError, and a throwing getter propagates.
        "d0-for-await-errors",
        "async function main2() {\n  const bad = { [Symbol.asyncIterator]: 5, [Symbol.iterator]() { return [1, 2][Symbol.iterator](); } };\n  try { for await (const x of bad) console.log(\"x\", x); } catch (e) { console.log(\"err \" + e.name); }\n  const si = { [Symbol.iterator]() { return this; }, next() { return 5; } };\n  try { for await (const x of si) {} console.log(\"no\"); } catch (e) { console.log(\"err2 \" + e.name); }\n  const ai = { [Symbol.asyncIterator]() { return this; }, next() { return Promise.resolve(5); } };\n  try { for await (const x of ai) {} console.log(\"no2\"); } catch (e) { console.log(\"err3 \" + e.name); }\n  const rc = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { return 5; } };\n  try { for await (const x of rc) break; } catch (e) { console.log(\"err4 \" + e.name); }\n  const gt = { get [Symbol.asyncIterator]() { throw new Error(\"getter\"); }, [Symbol.iterator]() { return [1][Symbol.iterator](); } };\n  try { for await (const x of gt) console.log(x); } catch (e) { console.log(\"err5 \" + e.message); }\n  const vr = { [Symbol.iterator]() { return this; }, next() { return { value: Promise.reject(new Error(\"vr\")), done: false }; } };\n  try { for await (const x of vr) console.log(x); } catch (e) { console.log(\"err6 \" + e.message); }\n}\nmain2();\n",
    ),
    (
        // for-await microtask accounting: two ticks per sync item and
        // per async item, and the done step of a sync-from-sync
        // iterator still awaits its value (matching AsyncFromSync).
        "d0-for-await-ticks",
        "async function main2() {\n  const log = [];\n  Promise.resolve().then(() => log.push(\"t1\")).then(() => log.push(\"t2\")).then(() => log.push(\"t3\")).then(() => log.push(\"t4\")).then(() => log.push(\"t5\")).then(() => log.push(\"t6\")).then(() => log.push(\"t7\")).then(() => log.push(\"t8\"));\n  log.push(\"s\");\n  for await (const x of [1, 2]) log.push(\"x\" + x);\n  log.push(\"e\");\n  console.log(log.join(\",\"));\n}\nmain2();\n",
    ),
    (
        // yield* return through a delegate runs the outer finally (the
        // delegate's done return propagates as a return completion).
        "d0-yield-star-outer-finally",
        "function* inner() { try { yield 1; } finally { console.log(\"inner-fin\"); } }\nfunction* outer() { try { yield* inner(); } finally { console.log(\"outer-fin\"); } }\nconst it = outer(); it.next();\nconsole.log(JSON.stringify(it.return(\"R\")));\n",
    ),
    (
        // A labeled awaited loop inside try/finally still segments
        // (stmt_contains_await descends through the label), and a label
        // on a desugared for-of stays on its loop so `continue outer` is
        // legal. Node: h= / fin / t=t
        "d0-async-labeled-in-try",
        "async function h() { let s = \"\"; outer: for (const k of [\"a\", \"b\"]) { for (const q of [\"x\", \"y\"]) { if (q === \"y\") continue outer; } await 0; s += k; } return s; }\nasync function t() { try { outer: while (true) { await 0; break outer; } return \"t\"; } finally { console.log(\"fin\"); } }\nasync function main2() { console.log(\"h=\" + await h()); console.log(\"t=\" + await t()); }\nmain2();\n",
    ),
    (
        // v-flag set operations also in the backtracking engine (a
        // backreference/look-ahead forces it). Node: - aa - / a-c / a-c / --- / -b-
        "d0-regexp-v-set-bt",
        "console.log(\"bb aa cc\".replace(/([[a-z]&&[^aeiou]])\\1/gv, \"-\"));\nconsole.log(\"a-c\".replace(/([[a-z]--[aeiou]])(?=.)/gv, \"-\"));\nconsole.log(\"abc\".replace(/[[a-c]&&b]/gv, \"-\"));\nconsole.log(\"abc\".replace(/[[ab]c]/gv, \"-\"));\nconsole.log(\"abc\".replace(/[^b]/gv, \"-\"));\n",
    ),
    (
        // Lookbehind is matched right-to-left (greedy captures take the
        // longest prefix, lazy the shortest), repeated capture groups
        // clear their slots on each iteration, and a zero-width repeat
        // does not spin. Node: 123 / 3 / aa / ab / U,b / true / true
        "d0-regexp-lookbehind-repeat-captures",
        "console.log(/(?<=(\\d+))$/.exec(\"123\")[1]);\nconsole.log(/(?<=(\\d+?))$/.exec(\"123\")[1]);\nconsole.log(/(?<=(a*))b/.exec(\"aab\")[1]);\nconsole.log(/(?<=(a|ab))c/.exec(\"abc\")[1]);\nconsole.log(/(?:(a)|(b))+/.exec(\"ab\").slice(1).map(x => x === undefined ? \"U\" : x).join(\",\"));\nconsole.log(/(a*)*/.exec(\"b\")[1] === undefined);\nconsole.log(/(?:a|)*/.exec(\"b\")[1] === undefined);\n",
    ),
    (
        // Non-u `i` folds only within ASCII/same-script pairs, u-mode
        // class escapes stay JS-defined (ASCII \\w/\\d, JS \\s), and a
        // u-mode lastIndex inside a surrogate pair aligns back.
        // Node: false true / false true / true true / false true false true / false true false true / true false / false true / 0 😀 2
        "d0-regexp-unicode-case-sets",
        "console.log(/k/i.test(\"\\u212A\"), /k/iu.test(\"\\u212A\"));\nconsole.log(/[a-z]/i.test(\"\\u017F\"), /[a-z]/iu.test(\"\\u017F\"));\nconsole.log(/\\u00E9/i.test(\"\\u00C9\"), /\\u00E9/iu.test(\"\\u00C9\"));\nconsole.log(/\\w/u.test(\"é\"), /\\w/iu.test(\"\\u212A\"), /[\\w]/u.test(\"é\"), /[^\\w]/u.test(\"é\"));\nconsole.log(/\\d/u.test(\"٣\"), /\\D/u.test(\"a\"), /[^\\D]/u.test(\"5\"), /[a\\D]/u.test(\"5\"));\nconsole.log(/\\s/u.test(\"\\u00A0\"), /\\s/u.test(\"\\u200B\"));\nconsole.log(/\\b/u.test(\"é\"), /\\bé/u.test(\"é\"));\nconst r = /./uy; r.lastIndex = 1; const m = r.exec(\"😀\"); console.log(m.index, m[0], r.lastIndex);\n",
    ),
    (
        // Duplicate named groups in disjoint alternatives, invalid
        // duplicates rejected, non-u \\k without named groups, sticky
        // function replacement starting at lastIndex, and an
        // out-of-range sticky lastIndex.
        // Node: {"x":"b"} / true / a / true / aX 2 / false 0 / bb
        "d0-regexp-named-duplicate-sticky",
        "const m = /(?<x>a)|(?<x>b)/.exec(\"b\");\nconsole.log(JSON.stringify(m.groups));\nlet bad = false;\ntry { new RegExp(\"(?<x>a)(?<x>b)\"); } catch (e) { bad = e.name === \"SyntaxError\"; }\nconsole.log(bad);\nconsole.log(\"a\".replace(/(?<x>a)/, \"$<x>\"));\nconsole.log(/\\k<a>/.test(\"k<a>\"));\nconst r = /a/y; r.lastIndex = 1; console.log(\"aa\".replace(r, () => \"X\"), r.lastIndex);\nconst o = /a*/y; o.lastIndex = 5; console.log(o.test(\"ab\"), o.lastIndex);\nconsole.log(/(?<x>a)|(?<x>b)\\k<x>/.exec(\"bb\")[0]);\n",
    ),
    (
        // Unicode property escapes: exact alias validation, gc/sc/scx, Unicode 17 scripts and properties, \\p/\\P with i in u/v mode, and surrogate escapes. Compared line-for-line against Node.
        "d0-regexp-property-escapes",
        "const rows = [\n  [\"gc\", \"\\\\p{General_Category=Uppercase_Letter}\", \"u\", \"A\"],\n  [\"gcShort\", \"\\\\p{gc=Lu}\", \"u\", \"a\"],\n  [\"script\", \"\\\\p{Script=Greek}\", \"u\", \"α\"],\n  [\"scx\", \"\\\\p{scx=Grek}\", \"u\", \"α\"],\n  [\"newScript\", \"\\\\p{sc=Beria_Erfe}\", \"u\", \"\\u{16EA0}\"],\n  [\"unknown\", \"\\\\p{sc=Unknown}\", \"u\", \"\\u0378\"],\n  [\"unknownAscii\", \"\\\\p{sc=Unknown}\", \"u\", \"A\"],\n  [\"cwkcf\", \"\\\\p{Changes_When_NFKC_Casefolded}\", \"u\", \"A\"],\n  [\"cwkcfLower\", \"\\\\p{CWKCF}\", \"u\", \"a\"],\n  [\"surrogate\", \"\\\\p{General_Category=Surrogate}\", \"u\", \"A\"],\n  [\"negSurrogate\", \"\\\\P{General_Category=Surrogate}\", \"u\", \"A\"],\n  [\"loose\", \"\\\\p{ascii}\", \"u\", \"A\"],\n  [\"bareScript\", \"\\\\p{Han}\", \"u\", \"\\u6F22\"],\n  [\"rgiU\", \"\\\\p{RGI_Emoji}\", \"u\", \"😀\"],\n  [\"propI\", \"\\\\p{Lowercase}\", \"iu\", \"A\"],\n  [\"negPropIU\", \"\\\\P{Lowercase}\", \"iu\", \"A\"],\n  [\"negPropIV\", \"\\\\P{Lowercase}\", \"iv\", \"A\"],\n  [\"negClassIV\", \"[^\\\\p{Lowercase}]\", \"iv\", \"A\"],\n  [\"classNegIU\", \"[^\\\\p{Lowercase}]\", \"iu\", \"A\"],\n  [\"surPair\", \"\\\\uD83D\\\\uDE00\", \"u\", \"😀\"],\n  [\"surLone\", \"\\\\uD800\", \"u\", \"\\uFFFD\"],\n];\nfor (const [name, p, f, s] of rows) {\n  try { console.log(name + \":\" + new RegExp(p, f).test(s)); } catch (e) { console.log(name + \":ERR\"); }\n}\n",
    ),
    (
        // u/v scalar regexes preserve lone surrogate code units instead of
        // conflating them with U+FFFD (Node-compared).
        "d0-regexp-unicode-lone-surrogates",
        "const s = \"\\uD800\";\nconst code = (m) => m ? m[0].charCodeAt(0) : \"null\";\nconsole.log(/\\uFFFD/u.test(s), /\\uFFFD/v.test(s));\nconsole.log(/\\uD800/u.test(s), /\\uD800/v.test(s));\nconsole.log(code(/./u.exec(s)), code(/./v.exec(s)));\nconsole.log(code(/[\\uD800-\\uDFFF]/u.exec(s)));\nconsole.log(/\\uD800/u.test(\"\\uFFFD\"), /\\uD800/v.test(\"\\uFFFD\"));\nconsole.log(\"a\\uD800b\".replace(/\\uD800/u, \"X\").length, \"a\\uD800b\".split(/\\uD800/u).length);\nconsole.log(/\\p{General_Category=Surrogate}/u.test(s), /\\p{General_Category=Surrogate}/v.test(s));\nconsole.log(\"😀\".match(/\\uDE00/u));\nconsole.log(/^.$/u.test(\"😀\"), /^..$/u.test(\"😀\"));\nconsole.log(/[^\\uD800]/u.test(s), /[^a]/u.test(s));\nconsole.log(code(s.match(/[\\s\\S]/u)));\n",
    ),
    (
        // Properties of strings (RGI_Emoji family) in v mode: standalone matching, quantifiers, captures, lookbehind, class unions, \\q longest-string matching, and invalid uses. Compared against Node.
        "d0-regexp-string-properties",
        "const rows = [\n  [\"rgiReplace\", \"\\\\p{RGI_Emoji}\", \"v\", \"a😀b\"],\n  [\"basicReplace\", \"\\\\p{Basic_Emoji}\", \"v\", \"©️\"],\n  [\"keycap\", \"\\\\p{Emoji_Keycap_Sequence}\", \"v\", \"1️⃣\"],\n  [\"modSeq\", \"\\\\p{RGI_Emoji_Modifier_Sequence}\", \"v\", \"👍🏽\"],\n  [\"flag\", \"\\\\p{RGI_Emoji_Flag_Sequence}\", \"v\", \"🇫🇷\"],\n  [\"tag\", \"\\\\p{RGI_Emoji_Tag_Sequence}\", \"v\", \"🏴󠁧󠁢󠁳󠁣󠁴󠁿\"],\n  [\"zwj\", \"\\\\p{RGI_Emoji_ZWJ_Sequence}\", \"v\", \"👨‍👩‍👧‍👦\"],\n  [\"rgiSeq\", \"\\\\p{RGI_Emoji}\", \"v\", \"👨‍👩‍👧‍👦\"],\n  [\"basicInU\", \"\\\\p{Basic_Emoji}\", \"u\", \"😀\"],\n  [\"negRgi\", \"\\\\P{RGI_Emoji}\", \"v\", \"a\"],\n];\nfor (const [name, p, f, s] of rows) {\n  try { console.log(name + \":\" + new RegExp(p, f).test(s)); } catch (e) { console.log(name + \":ERR\"); }\n}\nconsole.log(\"quant\", \"😀😀x\".replace(/\\p{RGI_Emoji}*/gv, \"-\"));\nconsole.log(\"capture\", /(?<e>\\p{RGI_Emoji})/v.exec(\"😀\").groups.e.length);\nconsole.log(\"lookbehind\", /(?<=\\p{RGI_Emoji})x/v.test(\"😀x\"), /(?<=\\p{RGI_Emoji})x/v.test(\"x\"));\nconsole.log(\"class\", /[\\p{Basic_Emoji}]/v.test(\"😀\"), /[a\\p{Basic_Emoji}]/v.test(\"a\"));\nconsole.log(\"lazy\", \"😀😀\".match(/\\p{RGI_Emoji}+?/v)[0].length);\nconsole.log(\"qLongest\", \"ab\".match(/[\\q{a|ab}]/v)[0]);\nconsole.log(\"qBt\", \"xy!\".replace(/[\\q{xy}](?=.)/gv, \"-\"));\nlet bad = false;\ntry { new RegExp(\"[^\\\\p{Basic_Emoji}]\", \"v\"); } catch (e) { bad = e.name === \"SyntaxError\"; }\nconsole.log(\"negClass\", bad);\n",
    ),
    (
        // Sticky lastIndex coercion, zero-width sticky, d-flag indices with duplicate named groups, source/toString, empty v classes, quantified captures, and sticky unicode offsets. Compared against Node.
        "d0-regexp-sticky-indices",
        "const rows = [\n  [\"stickyMiss\", \"/a/y\", \"ba\"],\n  [\"stickyHit\", \"/a/y\", \"ba\"],\n];\nconst r = /a/y;\nr.lastIndex = \"1\";\nconsole.log(\"coerce\", r.test(\"ba\"), r.lastIndex);\nconst z = /(?:)/y;\nz.lastIndex = 1;\nconsole.log(\"zero\", z.exec(\"ab\").index, z.lastIndex);\nconst m = /(?<x>a)(b)?/d.exec(\"a\");\nconsole.log(\"indices\", JSON.stringify(m.indices));\nconsole.log(\"dgroups\", JSON.stringify(m.indices.groups));\nconst g = \"xy\".matchAll(/(?:(?<a>x)|(?<a>y))/gd);\nconst out = [];\nfor (const hit of g) out.push(hit.groups.a + \":\" + hit.indices.groups.a.join(\"-\"));\nconsole.log(out.join(\",\"));\nconsole.log(\"source\", new RegExp(\"\").source, new RegExp(\"a/b\").source);\nconsole.log(\"toString\", new RegExp(\"a/b\", \"g\").toString());\nconsole.log(\"emptyV\", new RegExp(\"[]\", \"v\").test(\"a\"), /[^]/v.test(\"a\"));\nconsole.log(\"dupCapture\", /(?:(?<a>x)|(?<a>y))+/.exec(\"xyx\").slice(1).map(x => x === undefined ? \"U\" : x).join(\",\"));\nconsole.log(\"quantClear\", /((a)?b)+/.exec(\"abb\").slice(1).map(x => x === undefined ? \"U\" : x).join(\",\"));\nconsole.log(\"stickyUnicode\", (() => { const u = /./uy; u.lastIndex = 1; return [u.exec(\"😀\").index, u.lastIndex, u.exec(\"x\"), u.lastIndex].join(\",\"); })());\n",
    ),
    (
        // Nested FnDecl captures of an enclosing closure's locals stay
        // per-invocation: two concurrent scheduled callbacks must read
        // their own captured state (Node-compared).
        "d0-nested-fn-decl-capture",
        "const queue = [];\nfunction schedule(f) { queue.push(f); }\nconst then = function (x, cb) {\n  const self = x;\n  function invoke(value) { return cb(value); }\n  function other() { return self; }\n  schedule(function () { console.log(invoke(self) + \":\" + other()); });\n};\nthen(20, function (v) { return v + 22; });\nthen(30, function (v) { return v + 12; });\nwhile (queue.length) queue.shift()();\n",
    ),
    (
        // Promise-style concurrent then/catch chains with nested FnDecl
        // handlers: the fulfilled task must see its own promise and value
        // while the rejected task sees its rejection (Node-compared).
        "d0-concurrent-then-catch-chains",
        "const queue = [];\nfunction schedule(f) { queue.push(f); }\nconst proto = {\n  then: function (fulfilled, rejected) {\n    const self = this;\n    let done = false;\n    function _fulfilled(value) { return typeof fulfilled === \"function\" ? fulfilled(value) : value; }\n    function _rejected(exception) {\n      if (self.inspect().state === \"rejected\" && typeof rejected === \"function\") { return rejected(exception); }\n      return exception;\n    }\n    schedule(function () {\n      self.promiseDispatch(function (value) {\n        if (done) { return; }\n        done = true;\n        const out = _fulfilled(value);\n        if (out !== undefined) { console.log(out); }\n      }, \"when\", [function (exception) {\n        if (done) { return; }\n        done = true;\n        const out = _rejected(exception);\n        if (out !== undefined) { console.log(out); }\n      }]);\n    });\n  }\n};\nfunction make(value, err) {\n  const p = Object.create(proto);\n  const descriptor = { when: function (rej) { return err !== undefined ? (rej ? rej(err) : err) : value; } };\n  p.promiseDispatch = function (resolve, op, args) {\n    const r = descriptor[op].apply(p, args);\n    if (resolve) { resolve(r); }\n  };\n  p.inspect = function () { return { state: err !== undefined ? \"rejected\" : \"fulfilled\", value: value }; };\n  return p;\n}\nmake(20).then(function (v) { return v + 22; });\nmake(0, \"boom\").then(function (v) { console.log(\"ok:\" + v); }, function (e) { return \"catch:\" + e; });\nwhile (queue.length) queue.shift()();\n",
    ),
    (
        // u/v scalar regexes with lone surrogates must not collide with real
        // scalars in the old Plane 15 sentinel block, and surrogate code
        // points keep their JS property classification. Node-compared.
        "d0-regexp-lone-surrogate-parity",
        r#"const lone = "\uD800";
const real = "\u{F0000}";
const rows = [
  ["realF0000", "\\u{F0000}", "u", lone],
  ["realRange", "[\\u{F0000}-\\u{F07FF}]", "u", lone],
  ["loneReal", "\\uD800", "u", real],
  ["dotLone", ".", "u", lone],
  ["propCo", "\\p{Co}", "u", lone],
  ["propNegCo", "\\P{Co}", "u", lone],
  ["propAssigned", "\\p{Assigned}", "u", lone],
  ["propNegAssigned", "\\P{Assigned}", "u", lone],
  ["propAny", "\\p{Any}", "u", lone],
  ["propNegAny", "\\P{Any}", "u", lone],
  ["propUnknown", "\\p{sc=Unknown}", "u", lone],
  ["propNegUnknown", "\\P{sc=Unknown}", "u", lone],
  ["propC", "\\p{gc=C}", "u", lone],
  ["propNegC", "\\P{gc=C}", "u", lone],
  ["propL", "\\P{L}", "u", lone],
  ["propCs", "\\p{Cs}", "u", lone],
  ["propNegClass", "[^\\p{Co}]", "u", lone],
  ["propSurAscii", "\\p{General_Category=Surrogate}", "u", "A"],
  ["propCoReal", "\\p{Co}", "u", real],
];
for (const [name, p, f, s] of rows) {
  try { console.log(name + ":" + new RegExp(p, f).test(s)); } catch (e) { console.log(name + ":ERR"); }
}
const mixed = "a\uD800b";
const m = /(?:a)(.)(?:b)/u.exec(mixed);
console.log("offset", m.index, m[1].charCodeAt(0), m[0].length);
console.log("matchAll", Array.from(mixed.matchAll(/./gu), (x) => x.index + ":" + x[0].charCodeAt(0)).join(","));
console.log("replace", mixed.replace(/./gu, (c) => c.charCodeAt(0)));
console.log("split", mixed.split(/./u).map((x) => x.length).join(","));
console.log("lookbehind", /(?<=\uD800)b/u.exec(mixed).index);
console.log("vSur", /[\uD800-\uDFFF]/v.test(lone), /[^\uD800]/v.test(lone));
console.log("dotReal", /^.$/u.exec(real)[0].length);
const uy = /./uy;
uy.lastIndex = 1;
console.log("lastIndexPair", uy.exec("\uD83D\uDE00").index, uy.lastIndex);
"#,
    ),
    (
        // Property escape, unicode-set, lookbehind/backreference, sticky/
        // indices and edge-syntax parity rows audited against Node v26.
        "d0-regexp-parity-edges",
        r#"const testRe = (p, f, s) => { try { return new RegExp(p, f).test(s); } catch (e) { return "ERR:" + e.name; } };
const propRows = [
  ["pLowerNegI", "\\P{Lowercase}", "iu", "A"],
  ["pLowerNegV", "\\P{Lowercase}", "iv", "A"],
  ["pClassNegIV", "[^\\p{Lowercase}]", "iv", "A"],
  ["pClassNegIU", "[^\\p{Lowercase}]", "iu", "A"],
  ["pSc", "\\p{Script=Greek}", "u", "α"],
  ["pScx", "\\p{scx=Grek}", "u", "α"],
  ["pScxNeg", "\\P{scx=Grek}", "u", "α"],
  ["pEmoji", "\\p{Emoji}", "u", "😀"],
  ["pExtended", "\\p{Extended_Pictographic}", "u", "😀"],
  ["pUnknown", "\\p{sc=Unknown}", "u", "\u0378"],
  ["pLooseBad", "\\p{lu}", "u", "A"],
  ["pScBeria", "\\p{sc=Beria_Erfe}", "u", "\u{16EA0}"],
  ["rgiU", "\\p{RGI_Emoji}", "u", "😀"],
  ["rgiV", "\\p{RGI_Emoji}", "v", "😀"],
  ["negRgi", "\\P{RGI_Emoji}", "v", "a"],
];
for (const [name, p, f, s] of propRows) console.log(name + ":" + testRe(p, f, s));
const vRows = [
  ["inter", "[\\p{Lu}&&\\p{ASCII}]", "v", "A"],
  ["interMiss", "[\\p{Lu}&&\\p{ASCII}]", "v", "a"],
  ["sub", "[\\p{ASCII}--[A-Z]]", "v", "a"],
  ["subUpper", "[\\p{ASCII}--[A-Z]]", "v", "A"],
  ["nested", "[[a-z]&&[aeiou]]", "v", "e"],
  ["qAlt", "[\\q{abc|ab}]", "v", "ab"],
  ["qLong", "[\\q{abc|ab}]", "v", "abc"],
  ["qNeg", "[^\\q{ab}]", "v", "a"],
  ["emptyV", "[]", "v", "a"],
  ["negEmptyV", "[^]", "v", "a"],
  ["wordInter", "[\\w&&\\d]", "v", "1"],
  ["wordInterA", "[\\w&&\\d]", "v", "a"],
  ["dashV", "[a-z--[aeiou]]", "v", "b"],
  ["reservedV", "[\\p{ASCII}&&\\p{Letter}]", "v", "A"],
  ["emptyInter", "[\\p{ASCII}&&\\p{Greek}]", "v", "a"],
  ["vComp", "[^[a]]", "v", "a"],
  ["vCompB", "[^[a]]", "v", "b"],
  ["vInterNest", "[[a-z]&&[^aeiou]]", "v", "b"],
  ["vSubNest", "[[a-z]--[aeiou]]", "v", "e"],
  ["vRangeAstral", "[😀-😄]", "v", "😁"],
  ["vPropString", "[\\p{Basic_Emoji}a]", "v", "a"],
  ["vAmpLiteral", "[a&&b]", "v", "a"],
  ["vIntersectEmpty", "[[a]&&[b]]", "v", "a"],
];
for (const [name, p, f, s] of vRows) console.log("v." + name + ":" + testRe(p, f, s));
const execInfo = (p, f, s) => {
  const m = new RegExp(p, f).exec(s);
  if (!m) return "null";
  return JSON.stringify([m.index, m[0], m.length, Array.from(m, (x) => x === undefined ? null : x).length, m.groups ? m.groups : null]);
};
const lookRows = [
  ["lbSimple", "(?<=a)b", "", "ab"],
  ["lbVar", "(?<=a+)b", "", "aaab"],
  ["lbAlt", "(?<=ab|c)d", "", "abd"],
  ["lbCap", "(?<=([a-c]+))d", "", "abd"],
  ["lbNeg", "(?<!a)b", "", "ab"],
  ["lbUni", "(?<=😀)x", "u", "😀x"],
  ["lbBound", "(?<=\\b)x", "", " x"],
  ["backref", "(a)\\1", "", "aa"],
  ["backrefUnmatched", "(a)?\\1b", "", "b"],
  ["backrefFwd", "\\1(a)", "", "a"],
  ["backrefNamed", "(?<x>ab)\\k<x>", "", "abab"],
  ["backrefI", "(a)\\1", "i", "aA"],
  ["backrefUni", "(😀)\\1", "u", "😀😀"],
  ["lookaheadCap", "(?!(x))(.)", "", "y"],
  ["lookboth", "(?<=a(?=b))b", "", "ab"],
  ["lookQuant", "(?=(a+))\\1b", "", "aaab"],
  ["lbRepeatCap", "(?<=(a+))b", "", "aaab"],
  ["lbAltCap", "(?<=(a)|(b))c", "", "bc"],
  ["backrefNamedDup", "(?<x>a)|(?<x>b)\\k<x>", "u", "bb"],
  ["lookBehindLone", "(?<=\\uD800)x", "u", "\uD800x"],
  ["lookQuantLazy", "(?=(a+?))\\1b", "", "aaab"],
];
for (const [name, p, f, s] of lookRows) console.log("look." + name + ":" + execInfo(p, f, s));
const r = /a/y;
r.lastIndex = "1";
console.log("sticky.coerce", r.test("ba"), r.lastIndex);
const zn = /a/y;
zn.lastIndex = -1;
console.log("sticky.neg", zn.test("ba"), zn.lastIndex);
const zq = /(?:)/y;
zq.lastIndex = 2;
console.log("sticky.zero", zq.exec("ab").index, zq.lastIndex);
const m = /(?<x>a)(b)?/d.exec("a");
console.log("indices", JSON.stringify(m.indices), JSON.stringify(m.indices.groups));
const flags = new RegExp("a", "yusgimd");
console.log("flags", flags.flags, flags.hasIndices, flags.unicode, flags.sticky);
const synRows = [
  ["uBadIdentity", "\\a", "u", "a"],
  ["uBadDash", "\\-", "u", "-"],
  ["uBadClassEscape", "[\\a]", "u", "a"],
  ["uQuantDouble", "a**", "u", "aa"],
  ["uQuantPlusStar", "a+*", "u", "aa"],
  ["uQuantNothing", "*a", "u", "a"],
  ["uRangeOrder", "[z-a]", "u", "a"],
  ["uBraceOver", "\\u{110000}", "u", "x"],
  ["uLoneBrace", "{", "u", "{"],
  ["loneBrace", "{", "", "{"],
  ["uBraceComma", "a{1,}", "u", "aaa"],
  ["uBraceLazy", "a{1,2}?", "u", "aa"],
  ["uNamedBad", "(?<1x>a)", "u", "a"],
  ["uSurrogatePairLit", "\\uD83D\\uDE00", "u", "😀"],
  ["uSurrogatePairLone", "\\uD83D\\uDE00", "u", "\uD83Dx"],
  ["uClassAstralRange", "[\\u{1F600}-\\u{1F64F}]", "u", "😀"],
  ["vBareAmp", "[a&b]", "v", "a"],
  ["vDoubleDashNoClass", "[a--b]", "v", "a"],
  ["vDashLiteral", "[-]", "v", "-"],
  ["invalidFlagUv", "a", "uv", "a"],
  ["invalidFlagX", "a", "x", "a"],
];
for (const [name, p, f, s] of synRows) console.log("syn." + name + ":" + testRe(p, f, s));
"#,
    ),
    (
        // v-flag set operations over string classes (\q and properties
        // of strings) and their empty-string edge: union/intersection/
        // subtraction, longest match and backtracking. Node-compared.
        "d0-regexp-v-string-set-ops",
        r#"function t(p, f, xs) { const re = new RegExp("^(?:" + p + ")$", f); return xs.map(s => re.test(s) ? 1 : 0).join(""); }
console.log(t("[\\q{a|ab}]", "v", ["a", "ab", "b"]));
console.log(t("[[\\q{a|ab}]--[a]]", "v", ["a", "ab", "b"]));
console.log(t("[[\\q{a|ab}]&&[a]]", "v", ["a", "ab", "b"]));
console.log(t("[[\\q{a|ab}]&&[\\q{ab|b}]]", "v", ["a", "ab", "b"]));
console.log(t("[[\\q{a|ab}]--[\\q{a}]]", "v", ["a", "ab", "b"]));
console.log(t("[[ab]--[\\q{a}]]", "v", ["a", "ab", "b"]));
console.log(t("[[\\q{a|ab}]--[\\p{ASCII}]]", "v", ["a", "ab"]));
console.log(t("[[\\q{a|ab}]&&[\\p{ASCII}]]", "v", ["a", "ab"]));
console.log(t("[[\\q{|a}]--[\\q{}]]", "v", ["", "a"]));
console.log(t("[[\\q{|a}]&&[\\q{}]]", "v", ["", "a"]));
console.log(t("[[\\q{a|ab|abc}]--[\\q{ab}]--[a]]", "v", ["a", "ab", "abc"]));
console.log(t("[[[\\q{ab}]--[\\q{bc}]]]", "v", ["ab", "bc"]));
console.log(t("[[\\p{Basic_Emoji}]&&[\\q{😀|a}]]", "v", ["😀", "a", "😁"]));
console.log(t("[[\\p{Basic_Emoji}]--[\\q{😀}]]", "v", ["😀", "😁", "a"]));
console.log(t("[[\\p{RGI_Emoji}]--[\\p{Basic_Emoji}]]", "v", ["😀", "👨‍👩‍👧‍👦", "a"]));
console.log("ab".match(/[\q{a|ab}]/v)[0]);
console.log("xy!".replace(/[\q{xy}](?=.)/gv, "-"));
console.log("ab cd x".replace(/[\q{ab|cd}]/gv, "-"));
"#,
    ),
    (
        // v-mode class syntax: reserved double punctuators, unescaped
        // syntax characters, set-operation operand grammar, and \q
        // escape restrictions. Node-compared.
        "d0-regexp-v-syntax-audit",
        r#"function err(p, f) { try { new RegExp(p, f); return false; } catch (e) { return e.name === "SyntaxError"; } }
console.log([err("[!!]", "v"), err("[..]", "v"), err("[$$]", "v"), err("[**]", "v"), err("[^^]", "v")].map(String).join(""));
console.log([err("[(]", "v"), err("[{]", "v"), err("[/]", "v"), err("[|]", "v"), err("[!]", "v")].map(String).join(""));
console.log([err("[a-\\q{z}]", "v"), err("[\\q{a}-z]", "v"), err("[\\q{a-b}]", "v"), err("[[\\q{a}]--[a]b]", "v"), err("[[a]--[b]&&[c]]", "v")].map(String).join(""));
console.log([err("[[a-z]--[a-c]&&[a-z]]", "v"), err("[[a-z]--[aeiou]bc]", "v"), err("[&&]", "v")].map(String).join(""));
console.log("a".replace(/[a--b]/v, "-"), "ab".replace(/[\q{ab}--c]/v, "-"), "b".replace(/[[a]--[b]--[c]]/v, "-"));
console.log(new RegExp("^[\\q{\\u0061}]$", "v").test("a"), new RegExp("^[\\q{\\x61}]$", "v").test("a"), new RegExp("^[\\q{\\cA}]$", "v").test("\u0001"), new RegExp("^[\\q{\\0}]$", "v").test("\u0000"));
console.log([err("[\\q{\\d}]", "v"), err("[\\q{\\_}]", "v"), err("[\\q{\\\"}]", "v")].map(String).join(""));
console.log("&".match(/[\&\&]/v)[0], new RegExp("^[\\|]$", "v").test("|"));
"#,
    ),
    (
        // Parser audit: legacy non-u quantified lookahead, escaped group
        // names in declarations and \k backreferences, huge quantifier
        // bounds, backtracking repeat bound, and Basic_Emoji chunked
        // single-code-point entries. Node-compared.
        "d0-regexp-audit-parser-edges",
        r#"console.log(/(?=a)?a/.test("a"), /(?!b)+a/.test("a"), /((?=a)?a)/.test("a"));
console.log(new RegExp("(?<a\\u0062>c)\\k<ab>").exec("cc")[0], new RegExp("(?<ab>c)\\k<a\\u0062>").exec("cc")[0]);
console.log(new RegExp("(?<a\\u0062>c)").exec("c").groups.ab, new RegExp("(?<\\u{61}b>c)\\k<ab>", "u").exec("cc")[0]);
console.log(/a{999999999999999999999}/.test("a"), /a{1,999999999999999999999}/.test("a"));
console.log(/a{1001}(?=b)/.test("a".repeat(1001) + "b"), /a{0,1001}(?=b)/.test("a".repeat(1001) + "b"));
console.log(/^\p{Basic_Emoji}$/v.test("😁"), /^\p{Basic_Emoji}$/v.test("😀"));
console.log(/^(?:\p{Basic_Emoji})$/v.test("©️"), /^(?:\p{RGI_Emoji})$/v.test("👨‍👩‍👧‍👦"));
"#,
    ),
    (
        "d0-weakref-fr-live",
        // Batch OS: live-entry WeakRef/FinalizationRegistry
        // surface (deterministic in both engines). Death-timing
        // cases are NOT pinned: anagama collects deterministically
        // at the drain checkpoint, Node lazily.
        "const live = { x: 1 };\nconst wr = new WeakRef(live);\nconsole.log(typeof WeakRef);\nconsole.log(wr.deref() === live);\nconsole.log(Object.prototype.toString.call(wr));\nconst fin = [];\nconst fr = new FinalizationRegistry((h) => fin.push(h));\nfr.register(live, \"held\");\nconsole.log(fr.unregister(live));\nconsole.log(fr.unregister(live));\nconsole.log(Object.prototype.toString.call(fr));\nsetTimeout(() => { console.log(wr.deref() === live); console.log(fin.length); }, 0);\n",
    ),
    (
        "d0-promise-executor-sync",
        "new Promise((r) => { console.log(\"exec\"); r(1); }).then((v) => console.log(\"then\" + v));\nconsole.log(\"after\");\nasync function bad() { await 1; throw new Error(\"boom\"); }\nbad().finally(() => console.log(\"fin\")).then(() => console.log(\"then2\"), (e) => console.log(\"caught:\" + e.message));\n",
    ),
    (
        "d0-strict-this",
        "function s() { 'use strict'; return this === undefined ? 'undef' : this === null ? 'null' : 'other'; }\nconsole.log(s());\nconsole.log(s.call(null));\nconsole.log(s.call(undefined));\nconsole.log(s.apply(null));\nfunction outer() { 'use strict'; function inner() { return typeof this; } return inner(); }\nconsole.log(outer());\nfunction outer2() { 'use strict'; const a = () => typeof this; return a.call(null); }\nconsole.log(outer2());\n",
    ),
    (
        "d0-strict-inherit-module",
        "'use strict';\nfunction f() { return typeof this; }\nconsole.log(f());\nfunction g() { function h() { return typeof this; } return h(); }\nconsole.log(g());\n",
    ),
    (
        "d0-missing-date-strings",
        "const d = new Date(0);\nconsole.log(d.toDateString());\nconsole.log(d.toTimeString().slice(0, 17));\nconsole.log(d.toUTCString());\nconst d2 = new Date(Date.UTC(2021, 4, 6, 7, 8, 9));\nconsole.log(d2.toDateString());\nconsole.log(d2.toTimeString().slice(0, 17));\nconsole.log(d2.toUTCString());\nconst bad = new Date(NaN);\nconsole.log(bad.toDateString());\nconsole.log(bad.toTimeString());\nconsole.log(bad.toUTCString());\n",
    ),
    (
        "d0-missing-array-methods",
        "const a = [1, 2, 3, 4, 5];\nconsole.log(a.fill(9, 1, 3).join(\",\"));\nconsole.log(a.join(\",\"));\nconst b = [1, 2, 3, 4, 5];\nconsole.log(b.copyWithin(0, 3).join(\",\"));\nconst c = [1, 2, 3, 4, 5];\nconsole.log(c.copyWithin(-2, -3, -1).join(\",\"));\nconst d = [1, 2, 3];\nconsole.log(d.fill(7).join(\",\"));\nfor (const k of [\"x\", \"y\"].keys()) { console.log(k); }\nfor (const v of [\"x\", \"y\"].values()) { console.log(v); }\nfor (const e of [\"x\", \"y\"].entries()) { console.log(e[0] + \":\" + e[1]); }\n",
    ),
    (
        "d0-missing-buffer",
        "const b = Buffer.alloc(8, 46);\nconsole.log(b.write(\"hello\"));\nconsole.log(b.toString());\nconst c = Buffer.alloc(10, 46);\nconsole.log(c.write(\"ab\", 3));\nconsole.log(c.toString());\nconst d = Buffer.alloc(10, 46);\nconsole.log(d.write(\"abcdef\", 2, 3));\nconsole.log(d.toString());\nconst e = Buffer.alloc(2, 46);\nconsole.log(e.write(\"€\"));\nconsole.log(e.toString());\nconsole.log(Buffer.compare(Buffer.from(\"abc\"), Buffer.from(\"abd\")));\nconsole.log(Buffer.compare(Buffer.from(\"abc\"), Buffer.from(\"abc\")));\nconsole.log(Buffer.compare(Buffer.from(\"abd\"), Buffer.from(\"abc\")));\nconsole.log(Buffer.compare(Buffer.from(\"ab\"), Buffer.from(\"abc\")));\n",
    ),
    (
        "d0-missing-object-guards",
        "try { Object.getPrototypeOf(null); } catch (e) { console.log(e.name); }\ntry { Object.getPrototypeOf(undefined); } catch (e) { console.log(e.name); }\ntry { Object.prototype.hasOwnProperty.call(null, \"k\"); } catch (e) { console.log(e.name); }\nconst o = {a: 1};\nconsole.log(Object.prototype.hasOwnProperty.call(o, \"a\"));\nconsole.log(Object.prototype.hasOwnProperty.call(o, \"b\"));\nconsole.log(Object.getPrototypeOf(o) !== null);\n",
    ),
    (
        "d0-missing-promises",
        "Promise.allSettled([Promise.resolve(1), Promise.reject(new Error(\"x\")), 3]).then((v) => {\n  for (const e of v) { console.log(e.status + \":\" + (e.status === \"fulfilled\" ? e.value : e.reason.message)); }\n});\nPromise.any([Promise.reject(1), Promise.resolve(2)]).then((v) => console.log(\"any:\" + v));\nPromise.any([Promise.reject(1), Promise.reject(new Error(\"b\"))]).catch((e) => { console.log(e.message); console.log(e.errors.length); });\nPromise.any([]).catch((e) => console.log(e.message));\nconsole.log(\"sync\");\n",
    ),
    // Batch PAH49: the typed/sealed tier at this HEAD rejects most of
    // these features explicitly (Object integrity statics are
    // T0-only, Symbol/tagged templates/iterators/promises/try-catch
    // are D0-only, RegExp split is D0-only), so they are pinned here
    // against Node on the dynamic tier instead.
    (
        "d0-object-integrity-defines",
        "const o = {x: 0, y: 0};\nObject.defineProperties(o, { x: { value: 10, enumerable: true }, y: { value: 32 } });\nObject.freeze(o);\nconsole.log(o.x + o.y);\nconsole.log(Object.isFrozen(o));\nconsole.log(Object.isSealed(o));\nconsole.log(Object.isExtensible(o));\nconst p = {a: 1};\nObject.seal(p);\nconsole.log(Object.isSealed(p));\nconsole.log(Object.isFrozen(p));\nObject.preventExtensions(p);\nconsole.log(Object.isExtensible(p));\n",
    ),
    (
        "d0-array-index-accessor",
        "const a = [1, 2, 3];\nlet gets = 0;\nObject.defineProperty(a, \"1\", { get: function () { gets = gets + 1; return 20; } });\nconsole.log(a[1]);\nconsole.log(gets);\nconsole.log(a.length);\nconsole.log(a[1] + a[2]);\nconsole.log(gets);\n",
    ),
    (
        "d0-symbol-math-coexist",
        "const s = Symbol(\"tag\");\nconst o = {};\no[s] = 41;\nconsole.log(o[s] + 1);\nconsole.log(typeof s);\nconsole.log(String(s));\nconsole.log(Math.max(1, 9, 4) + Math.min(3, 7));\nconst a = [1, 2];\nconsole.log(typeof a[Symbol.iterator]);\nconsole.log(Math.abs(-5) + Math.floor(3.9));\n",
    ),
    (
        "d0-loop-capture-var-let",
        "function capVar() {\n  const fs = [];\n  for (var i = 0; i < 3; i++) { fs.push(function () { return i; }); }\n  return fs[0]() * 100 + fs[1]() * 10 + fs[2]();\n}\nfunction capLet() {\n  const fs = [];\n  for (let j = 0; j < 3; j++) { fs.push(function () { return j; }); }\n  return fs[0]() * 100 + fs[1]() * 10 + fs[2]();\n}\nfunction capForInVar() {\n  const fs = [];\n  const o = {a: 1, b: 2};\n  for (var k in o) { fs.push(function () { return k; }); }\n  return fs[0]() + fs[1]();\n}\nfunction capForInLet() {\n  const fs = [];\n  const o = {a: 1, b: 2};\n  for (let k in o) { fs.push(function () { return k; }); }\n  return fs[0]() + fs[1]();\n}\nfunction capForOfConst() {\n  const fs = [];\n  for (const v of [10, 20]) { fs.push(function () { return v; }); }\n  return fs[0]() + fs[1]();\n}\nfunction capForOfVar() {\n  const fs = [];\n  for (var v of [10, 20]) { fs.push(function () { return v; }); }\n  return fs[0]() + fs[1]();\n}\nconsole.log(capVar());\nconsole.log(capLet());\nconsole.log(capForInVar());\nconsole.log(capForInLet());\nconsole.log(capForOfConst());\nconsole.log(capForOfVar());\n",
    ),
    (
        "d0-buffer-subarray-view",
        "const b = Buffer.from([1, 2, 3, 4, 5]);\nconst v = b.subarray(1, 4);\nconsole.log(v.length);\nv[0] = 99;\nconsole.log(b[1]);\nconsole.log(b.indexOf(99));\nconsole.log(v.indexOf(4));\nconst u = new Uint8Array([10, 20, 30, 40]);\nconst w = u.subarray(1, 3);\nw[1] = 77;\nconsole.log(u[2]);\nconsole.log(u.indexOf(77));\nconsole.log(Array.from(w).join(\",\"));\n",
    ),
    (
        "d0-utf16-split",
        "const s = \"a🙂b🙂c\";\nconsole.log(s.length);\nconsole.log(s.indexOf(\"🙂\"));\nconsole.log(s.split(\"🙂\").length);\nconsole.log(s.split(\"🙂\").join(\"|\"));\nconsole.log(\"a🙂b\".split(\"\").length);\nconsole.log(s.charCodeAt(0));\nconsole.log(s.charCodeAt(1));\n",
    ),
    (
        "d0-json-gap-truncation",
        "console.log(JSON.stringify({a: 1}, null, \"0123456789ABCDEF\"));\nconsole.log(JSON.stringify([1], null, 20));\nconsole.log(JSON.stringify({a: 1, b: 2}, null, \"\"));\nconsole.log(JSON.stringify({a: 1}, null, 0));\nconsole.log(JSON.stringify({a: 1}, null, \"\\t\").length);\nconsole.log(JSON.stringify([1, 2], null, \"--\"));\n",
    ),
    (
        "d0-tagged-template-identity",
        "function tag(s) { return s; }\nfunction f(v) { return tag`x${v}y`; }\nconst a = f(1);\nconst b = f(2);\nconsole.log(a === b);\nconsole.log(a.raw === b.raw);\nconsole.log(a[0] + a[1] + a[2]);\nconsole.log(a.raw[1]);\nfunction g() { return tag`plain`; }\nconsole.log(g() === g());\nconst c = tag`plain`;\nconst d = tag`plain`;\nconsole.log(c === d);\n",
    ),
    (
        "d0-array-iterator-objects",
        "const a = [10, 20, 30];\nconst v = a.values();\nconsole.log(v.next().value);\nconsole.log(v.next().value);\nconsole.log(v.next().done);\nconst k = a.keys();\nconsole.log(k.next().value);\nconst e = a.entries();\nconst first = e.next().value;\nconsole.log(first[0] + \":\" + first[1]);\nconsole.log(typeof a[Symbol.iterator]);\nconsole.log(typeof a.values);\nlet sum = 0;\nfor (const x of a.values()) { sum = sum + x; }\nconsole.log(sum);\n",
    ),
    (
        "d0-promise-all-set",
        "Promise.all(new Set([Promise.resolve(1), 2, Promise.resolve(3)])).then((v) => { console.log(v.join(\",\")); });\nPromise.all(new Set()).then((v) => { console.log(v.length); });\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-string-split-regexp",
        "const parts = \"a1b22c333d\".split(/[0-9]+/);\nconsole.log(parts.length);\nconsole.log(parts.join(\"|\"));\nconsole.log(\"x--y--z\".split(/-+/).join(\",\"));\nconsole.log(\"a1b2\".split(/([0-9])/).join(\",\"));\nconsole.log(\"a,b,c,d\".split(\",\", 2).join(\";\"));\nconsole.log(\"abc\".split(/x/).length);\n",
    ),
    (
        "d0-try-catch-rich",
        "function f(x) {\n  try {\n    if (x < 0) { throw new Error(\"neg\"); }\n    return \"ok\" + x;\n  } catch (e) {\n    return \"caught:\" + e.message;\n  }\n}\nconsole.log(f(1));\nconsole.log(f(-1));\nlet n = 0;\ntry { throw 41; } catch (e) { n = e + 1; }\nconsole.log(n);\ntry { JSON.parse(\"{\"); } catch (e) { console.log(e.name); }\nconsole.log(\"after\");\n",
    ),
    // Batch PAH52: PAH49-51 features the sealed tier rejects
    // (typed skip recorded in CASES above), pinned on D0 vs Node.
    (
        "d0-bigint-ops",
        "console.log(1n + 2n);\nconsole.log(5n * 3n);\nconsole.log(7n / 2n);\nconsole.log(2n ** 10n);\nconsole.log(1n - 3n);\nconsole.log(typeof 1n);\nconsole.log(3n > 2n);\nconsole.log(2n === 2n);\nconsole.log(1n == 1);\n",
    ),
    (
        "d0-bigint-mixed-typeerror",
        "try { const x = 1n + 1; console.log(x); } catch (e) { console.log(e.name); }\ntry { JSON.stringify(1n); } catch (e) { console.log(e.name); }\nconsole.log(String(42n) + \"!\");\n",
    ),
    (
        "d0-class-members",
        "class A { constructor(x) { this.x = x; } get() { return this.x + 1; } static s() { return 2; } }\nconst a = new A(41);\nconsole.log(a.get());\nconsole.log(A.s());\nclass F { n = 7; m = this.n + 1; }\nconsole.log(new F().m);\n",
    ),
    (
        "d0-class-extends",
        "class A { constructor(x) { this.x = x; } get() { return this.x; } }\nclass B extends A { y = 2; constructor(x) { super(x); } total() { return super.get() + this.y; } }\nconst b = new B(40);\nconsole.log(b.total());\nconsole.log(b instanceof A);\nconsole.log(b instanceof B);\nconsole.log({} instanceof A);\ntry { A(1); } catch (e) { console.log(e.name); }\n",
    ),
    (
        "d0-symbol-key-in",
        "const s = Symbol(\"k\");\nconst o = {};\no[s] = 41;\nconsole.log(s in o);\nconsole.log(Symbol(\"k\") in o);\nconsole.log(Object.getOwnPropertySymbols(o).length);\nconsole.log(Object.getOwnPropertySymbols(o)[0] === s);\nconsole.log(o[s]);\n",
    ),
    (
        "d0-symbol-key-order",
        "const s = Symbol(\"k\");\nconst o = {};\no.b = 1;\no[2] = 2;\no[1] = 3;\no[s] = 4;\no.a = 5;\nconsole.log(Reflect.ownKeys(o).map((k) => typeof k + \":\" + String(k)).join(\"|\"));\nconsole.log(Object.keys(o).join(\",\"));\nconsole.log(Object.getOwnPropertyNames(o).join(\",\"));\nconsole.log(Object.getOwnPropertySymbols(o).length);\n",
    ),
    (
        "d0-forof-protocol",
        "let s = 0;\nfor (const v of [1, 2, 3]) { s = s + v; }\nconsole.log(s);\nfor (const c of \"ab\") { console.log(c); }\nconst set = new Set([10, 20]);\nfor (const v of set) { console.log(v); }\n",
    ),
    (
        "d0-forof-iterator-close",
        "const log = [];\nconst it = {};\nit[Symbol.iterator] = function () { let i = 0; return { next: function () { i = i + 1; return { value: i, done: i > 3 }; }, return: function () { log.push(\"close\"); return { done: true }; } }; };\nfor (const v of it) { log.push(v); if (v === 2) { break; } }\nconsole.log(log.join(\",\"));\nconst thr = {};\nthr[Symbol.iterator] = function () { return { next: function () { return { value: 1, done: false }; }, return: function () { console.log(\"close-throw\"); return { done: true }; } }; };\ntry { for (const v of thr) { throw new Error(\"boom\"); } } catch (e) { console.log(e.message); }\n",
    ),
    (
        "d0-tagged-template-identity",
        "function tag(s, v) { return s; }\nfunction f(v) { return tag`x${v}y`; }\nconst a = f(1);\nconst b = f(2);\nconsole.log(a === b);\nconsole.log(a.raw === b.raw);\nconsole.log(a[0] + a[1] + a[2]);\nfunction g() { return tag`plain`; }\nconsole.log(g() === g());\n",
    ),
    (
        "d0-map-set-negzero",
        "const m = new Map();\nm.set(-0, 1);\nconsole.log(m.get(0));\nconsole.log(m.has(0));\nconsole.log(Object.is([...m.keys()][0], 0));\nconst s = new Set([-0]);\nconsole.log(s.has(0));\nconsole.log(Object.is([...s][0], 0));\n",
    ),
    (
        "d0-stable-sort",
        "const a = [{k: 1, v: 0}, {k: 1, v: 1}, {k: 0, v: 2}, {k: 1, v: 3}];\na.sort((x, y) => x.k - y.k);\nconsole.log(a.map((e) => e.v).join(\",\"));\nconst b = [\"b1\", \"a1\", \"b2\", \"a2\"];\nb.sort((x, y) => x[0] < y[0] ? -1 : x[0] > y[0] ? 1 : 0);\nconsole.log(b.join(\",\"));\n",
    ),
    (
        "d0-split-regexp-captures",
        "console.log(JSON.stringify(\"a1b2\".split(/([0-9])/)));\nconsole.log(JSON.stringify(\"a1b2\".split(/[0-9]/)));\nconsole.log(JSON.stringify(\"x--y--z\".split(/(-+)/)));\nconsole.log(JSON.stringify(\"abc\".split(/(?:)/)));\nconsole.log(JSON.stringify(\"a,b,c\".split(/,/, 2)));\n",
    ),
    (
        "d0-try-finally-completion",
        "function f() { try { return 1; } finally { return 2; } }\nconsole.log(f());\nfunction g() { let x = 0; try { throw new Error(\"e\"); } finally { x = 5; } return x; }\ntry { g(); } catch (e) { console.log(e.message); }\nfunction h() { for (const v of [1, 2, 3]) { try { if (v === 2) { break; } } finally { console.log(\"fin\" + v); } } return 9; }\nconsole.log(h());\n",
    ),
    (
        "d0-freeze-seal-strict",
        "'use strict';\nconst o = {x: 1};\nObject.freeze(o);\ntry { o.x = 5; } catch (e) { console.log(e.name); }\nconsole.log(o.x);\nconsole.log(Object.isFrozen(o));\nconst p = {y: 1};\nObject.seal(p);\np.y = 2;\nconsole.log(p.y);\ntry { p.z = 3; } catch (e) { console.log(e.name); }\ntry { delete p.y; } catch (e) { console.log(e.name); }\nconsole.log(Object.keys(p).join(\",\"));\n",
    ),
    (
        "d0-buffer-view-sharing",
        "const b = Buffer.from([1, 2, 3, 4, 5]);\nconst v = b.subarray(1, 4);\nv[0] = 99;\nv[2] = 77;\nconsole.log(b[1]);\nconsole.log(b[3]);\nconsole.log(v.length);\nconsole.log(Array.from(v).join(\",\"));\nconsole.log(b.indexOf(99));\nconst w = b.slice(2);\nw[0] = 55;\nconsole.log(b[2]);\nconsole.log(w.length);\n",
    ),
    // Batch PAH52 follow-up: dynamic-tier coverage for the PAH49-52
    // surface (classes, Reflect, AggregateError, iterator prototypes,
    // Map/Set -0, stable sort, replace patterns, matchAll, search,
    // BigInt, Object.groupBy, try/finally in loops). The sealed tier
    // still rejects these shapes, so they stay D0-only; nearest
    // package.json ESM strictness is a module-loading concern and is
    // out of scope here.
    (
        "d0-class-private-accessors",
        "class A {\n  #x = 1;\n  static s;\n  static { A.s = 40; }\n  get v() { return this.#x + A.s; }\n  set v(n) { this.#x = n; }\n}\nconst a = new A();\nconsole.log(a.v);\na.v = 2;\nconsole.log(a.v);\nconsole.log(A.s);\n",
    ),
    (
        "d0-class-static-block-accessors",
        "class B {\n  static s = 40;\n  static { B.s = B.s + 1; }\n  static get v() { return B.s; }\n  static set v(n) { B.s = n; }\n}\nconsole.log(B.v);\nB.v = 5;\nconsole.log(B.v);\n",
    ),
    (
        "d0-class-private-static-field",
        "class C {\n  static #p = 2;\n  static get v() { return C.#p * 10; }\n}\nconsole.log(C.v);\n",
    ),
    (
        "d0-reflect-apply-arguments",
        "function add(a, b) { return a + b; }\nfunction g() { return Reflect.apply(add, null, arguments); }\nconsole.log(g(1, 2));\nconsole.log(Reflect.apply(add, null, [4, 5]));\nconsole.log(Reflect.apply(Math.max, null, [3, 9, 4]));\nconsole.log(Reflect.apply(function (x) { return this.base + x; }, { base: 10 }, [5]));\n",
    ),
    (
        "d0-aggregate-error",
        "const e = new AggregateError([new Error(\"a\"), new Error(\"b\")], \"agg\");\nconsole.log(e.name);\nconsole.log(e.message);\nconsole.log(e.errors.length);\nconsole.log(e.errors[0].message);\nconsole.log(e instanceof Error);\nconsole.log(e instanceof AggregateError);\nconsole.log(String(e));\n",
    ),
    (
        "d0-array-iterator-prototype",
        "const a = [10, 20];\nconst it = a[Symbol.iterator]();\nconsole.log(Object.prototype.toString.call(it));\nconsole.log(Object.getPrototypeOf(it) === Object.getPrototypeOf(a.values()));\nconsole.log(it[Symbol.iterator]() === it);\nconsole.log(typeof it.next);\nconst v = a.values();\nconsole.log(Object.prototype.toString.call(v));\nconst e = a.entries();\nconsole.log(Object.prototype.toString.call(e));\nconsole.log(Object.prototype.toString.call(a.keys()));\n",
    ),
    (
        "d0-map-set-negzero-iteration",
        "const m = new Map();\nm.set(-0, \"v\");\nconsole.log(m.has(0));\nfor (const k of m.keys()) { console.log(Object.is(k, 0)); }\nconst s = new Set([-0]);\nconsole.log(s.has(0));\nfor (const v of s) { console.log(Object.is(v, 0)); }\nconsole.log([...m.keys()][0] === 0);\n",
    ),
    (
        "d0-sort-comparator-stability",
        "const a = [];\nfor (let i = 0; i < 20; i++) { a.push({ k: i % 3, v: i }); }\na.sort((x, y) => x.k - y.k);\nconsole.log(a.map((e) => e.v).join(\",\"));\nconst b = [\"b1\", \"a1\", \"b2\", \"a2\", \"c1\", \"a3\"];\nb.sort((x, y) => x.charCodeAt(0) - y.charCodeAt(0));\nconsole.log(b.join(\",\"));\n",
    ),
    (
        "d0-string-replace-dollar-patterns",
        "console.log(\"x\".replace(/x/, \"$$\"));\nconsole.log(\"abc\".replace(\"b\", \"$&$&\"));\nconsole.log(\"abc\".replace(/b/, \"$`\"));\nconsole.log(\"abc\".replace(/b/, \"$'\"));\nconsole.log(\"abc\".replace(/b/, \"$1\"));\nconsole.log(\"abc\".replace(/(b)/, \"[$1]\"));\nconsole.log(\"abc\".replace(\"b\", \"$&-$&-\"));\n",
    ),
    (
        "d0-string-replace-named-groups",
        "console.log(\"abc\".replace(/(b)/, \"[$<x>]\"));\nconsole.log(\"2024-01\".replace(/(?<y>[0-9]{4})-(?<m>[0-9]{2})/, \"$<m>/$<y>\"));\n",
    ),
    (
        "d0-string-matchall-forof",
        "const it = \"a1b22\".matchAll(/[0-9]+/g);\nfor (const m of it) { console.log(m[0] + \":\" + m.index); }\nconsole.log([...\"a1b22\".matchAll(/[0-9]+/g)].length);\n",
    ),
    (
        "d0-string-search-undefined",
        "console.log(\"abc\".search(undefined));\nconsole.log(\"xundefined\".search(undefined));\nconsole.log(\"abc\".search());\nconsole.log(\"undefined\".search(\"undefined\"));\nconsole.log(\"abc\".search(/b/));\n",
    ),
    (
        "d0-bigint-sign-edges",
        "console.log((-5n) / 2n);\nconsole.log((-5n) % 2n);\nconsole.log(5n / -2n);\nconsole.log(5n % -2n);\nconsole.log((-1n) ** 3n);\nconsole.log(0n ** 0n);\nconsole.log(2n ** 0n);\n",
    ),
    (
        "d0-bigint-shift-compare",
        "console.log(1n << 70n);\nconsole.log(-1n >> 2n);\nconsole.log(1n < 2);\nconsole.log(BigInt(\"0x10\"));\nconsole.log(2n ** 64n);\nconsole.log(String(BigInt(-0)));\n",
    ),
    (
        "d0-object-groupby-symbol",
        "const s = Symbol(\"s\");\nconst arr = [{ k: \"a\" }, { k: s }, { k: \"a\" }];\nconst g = Object.groupBy(arr, (o) => o.k);\nconsole.log(g.a.length);\nconsole.log(Object.getOwnPropertySymbols(g).length);\nconsole.log(g[s].length);\nconsole.log(g[s][0].k === s);\nconsole.log(Object.keys(g).join(\",\"));\n",
    ),
    (
        "d0-try-finally-loop",
        "function f() {\n  let log = \"\";\n  for (let i = 0; i < 3; i++) {\n    try { if (i === 1) { continue; } log = log + \"t\" + i; } finally { log = log + \"f\" + i; }\n  }\n  return log;\n}\nconsole.log(f());\nfunction g() {\n  let log = \"\";\n  for (const v of [1, 2, 3]) {\n    try { if (v === 2) { break; } log = log + \"b\" + v; } finally { log = log + \"z\" + v; }\n  }\n  return log;\n}\nconsole.log(g());\nfunction h() {\n  let log = \"\";\n  for (let i = 0; i < 3; i++) {\n    try { if (i === 1) { return log + \"ret\"; } log = log + i; } finally { log = log + \"!\"; }\n  }\n  return log;\n}\nconsole.log(h());\n",
    ),
    // Batch PAH53: PAH53 surface pinned on D0 vs Node. The sealed tier
    // rejects every shape here (T0 probe: private accessors and static
    // blocks are "unsupported callee", matchAll/search/native toString
    // are "unsupported in M1 subset", named-group replace and BigInt
    // literals are explicitly "D0 only", dynamic import is an unknown
    // function, array HOF statics are an unknown identifier), and tsgo
    // is absent in this worktree, so typed coverage is skipped: no
    // PAH53 case is added to CASES. T0-only and D1-only features are
    // likewise not pinned here. Each case was run on D0 (twice) and on
    // Node with identical output.
    (
        "d0-function-tostring-source-slice",
        "function add(a, b) { return a + b; }\nconst src = add.toString();\nconsole.log(src.includes(\"function add\"));\nconsole.log(src.indexOf(\"return a + b\") > 0);\nconst arrow = (x) => x * 2;\nconsole.log(arrow.toString().includes(\"x * 2\"));\nconst m = { m(a) { return a; } };\nconsole.log(m.m.toString().includes(\"m(a)\"));\nclass K { k() { return 1; } }\nconsole.log(K.prototype.k.toString().includes(\"k()\"));\nconsole.log(add.toString() === add.toString());\n",
    ),
    (
        "d0-function-tostring-accessor-async-class",
        "const o = { get g() { return 1; }, set s(v) {} };\nconst gd = Object.getOwnPropertyDescriptor(o, \"g\").get;\nconsole.log(gd.toString().includes(\"return 1\"));\nconst sd = Object.getOwnPropertyDescriptor(o, \"s\").set;\nconsole.log(sd.toString().includes(\"set\"));\nconsole.log((async function af(a) { return a; }).toString().includes(\"async\"));\nconsole.log((class Q { m() { return 2; } }).toString().includes(\"class Q\"));\n",
    ),
    (
        "d0-native-function-tostring",
        "console.log(Math.max.toString());\nconsole.log(Math.min.toString());\nconsole.log(Math.floor.toString());\nconsole.log(parseInt.toString());\nconsole.log(isNaN.toString());\nconsole.log(Object.keys.toString());\n",
    ),
    (
        "d0-private-accessor-compound-update",
        "class C {\n  #n = 10;\n  get n() { return this.#n; }\n  set n(v) { this.#n = v; }\n  inc() { this.#n += 5; return this.#n; }\n  post() { return this.#n++; }\n  pre() { return ++this.#n; }\n}\nconst c = new C();\nconsole.log(c.n);\nconsole.log(c.inc());\nconsole.log(c.post());\nconsole.log(c.n);\nconsole.log(c.pre());\nconsole.log(c.n);\n",
    ),
    (
        "d0-static-field-block-accessors",
        "class S {\n  static a = 1;\n  static #b = 2;\n  static { S.a = S.a + S.#b; }\n  static get sum() { return S.a; }\n  static set sum(v) { S.a = v; }\n  static { this.extra = 10; }\n}\nconsole.log(S.sum);\nS.sum = 7;\nconsole.log(S.sum);\nconsole.log(S.extra);\n",
    ),
    (
        "d0-computed-object-keys",
        "const k = \"x\";\nconst n = 1;\nconst o = { [k + n]: 10, [k]: 20, [\"y\"]: 30 };\nconsole.log(JSON.stringify(o));\nconsole.log(o.x1 + o.x + o.y);\nconst sym = Symbol(\"s\");\nconst p = { [sym]: 1, [\"a\" + \"b\"]: 2, [2]: \"two\", [1]: \"one\" };\nconsole.log(p.ab);\nconsole.log(p[2]);\nconsole.log(Object.keys(p).join(\",\"));\nconsole.log(p[sym]);\n",
    ),
    (
        "d0-reflect-apply-arraylike",
        "function f(a, b, c) { return a + b + c + this.base; }\nconst arrayLike = { 0: 1, 1: 2, 2: 3, length: 3 };\nconsole.log(Reflect.apply(f, { base: 10 }, arrayLike));\nconsole.log(Reflect.apply(f, { base: 0 }, { 0: 4, 1: 5, 2: 6, length: 3 }));\nconsole.log(Reflect.apply(Math.max, null, { 0: 3, 1: 9, 2: 2, length: 3 }));\nconsole.log(Reflect.apply(function () { return arguments.length; }, null, { 0: 1, length: 1 }));\n",
    ),
    (
        "d0-dynamic-import-promise-sync",
        "const p = import(\"data:text/javascript,export default 42\");\nconsole.log(p instanceof Promise);\nconsole.log(typeof p.then);\nconsole.log(Object.prototype.toString.call(p));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-matchall-iterator-next",
        "const it = \"a1b22\".matchAll(/([0-9]+)/g);\nconst r1 = it.next();\nconsole.log(r1.done, r1.value[0], r1.value[1], r1.value.index);\nconst r2 = it.next();\nconsole.log(r2.done, r2.value[0], r2.value.index);\nconst r3 = it.next();\nconsole.log(r3.done, r3.value);\nconsole.log(typeof it[Symbol.iterator]);\n",
    ),
    (
        "d0-replace-named-groups",
        "console.log(\"2024-01\".replace(/(?<y>[0-9]{4})-(?<m>[0-9]{2})/, \"$<m>/$<y>\"));\nconsole.log(\"abc\".replace(/(?<x>b)/, \"[$<x>]\"));\nconsole.log(\"abc\".replace(/(?<x>b)/, \"[$<nope>]\"));\nconsole.log(\"abc\".replace(/(b)/, \"$<x>\"));\nconsole.log(\"ab\".replace(/(?<a>a)(?<b>b)/, \"$<b>$<a>\"));\n",
    ),
    (
        "d0-bigint-shifts",
        "console.log(1n << 3n);\nconsole.log(8n >> 2n);\nconsole.log(-8n >> 1n);\nconsole.log(1n << 70n);\nconsole.log(-1n >> 100n);\nconsole.log(3n << 0n);\nconsole.log(1n << -1n);\nconsole.log(-1n << 2n);\n",
    ),
    (
        "d0-string-search-coercion",
        "console.log(\"abc\".search(undefined));\nconsole.log(\"xundefined\".search(undefined));\nconsole.log(\"abc\".search());\nconsole.log(\"undefined\".search(\"undefined\"));\nconsole.log(\"anullb\".search(null));\nconsole.log(\"abc\".search(/x/g));\nconsole.log(\"abc\".search(\"\"));\n",
    ),
    (
        "d0-array-hof-first-class",
        "const map = Array.prototype.map;\nconsole.log(map.call([1, 2, 3], (x) => x * 2).join(\",\"));\nconsole.log([].filter.call([1, 2, 3], (x) => x > 1).join(\",\"));\nconsole.log([].reduce.call([1, 2, 3], (a, b) => a + b, 0));\nconsole.log([].slice.call([1, 2, 3], 1).join(\",\"));\nconsole.log([].map.call([10, 20], function (x) { return x + this.k; }, { k: 1 }).join(\",\"));\nconsole.log([].map.call([1, 2], String).join(\"|\"));\n",
    ),
    (
        "d0-try-finally-nested-loop",
        "function f() {\n  let out = \"\";\n  outer: for (let i = 0; i < 3; i++) {\n    for (let j = 0; j < 3; j++) {\n      try {\n        if (j === 1) { continue outer; }\n        if (i === 2) { break outer; }\n        out += i + \"\" + j;\n      } finally {\n        out += \"f\" + i + j + \";\";\n      }\n    }\n  }\n  return out;\n}\nconsole.log(f());\n",
    ),
    // Batch PAH54 breadth: features the sealed tier rejects or does not
    // model are pinned on D0 against Node; typed cases are skipped in
    // this worktree (tsgo absent), so nothing here claims a sealed shape.
    (
        "d0-regexp-no-match-null",
        "const m = \"abc\".match(/x/);\nconsole.log(m);\nconsole.log(m === null);\nconst e = /z/.exec(\"abc\");\nconsole.log(e);\nconsole.log(e === null);\nconsole.log(\"abc\".match(/b/)[0]);\nconsole.log(\"abc\".search(/x/));\nconsole.log(\"abc\".match(/x/g));\n",
    ),
    (
        "d0-regexp-undefined-captures",
        "const m = /(a)?(b)/.exec(\"b\");\nconsole.log(m.length);\nconsole.log(m[0], m[1], m[2]);\nconsole.log(typeof m[1]);\nconsole.log(String(m[1]));\nconsole.log(JSON.stringify(m));\nconsole.log(m.index, m.input);\nconst n = /(?<x>a)?b/.exec(\"b\");\nconsole.log(n.groups.x);\nconsole.log(typeof n.groups.x);\nconsole.log(JSON.stringify(n.groups));\nconsole.log(\"x\" in n.groups);\n",
    ),
    (
        "d0-regexp-array-elements",
        "const m = /([0-9]+)-([a-z]+)/.exec(\"xx 42-ab yy\");\nconsole.log(m[0], m[1], m[2]);\nconsole.log(m.index, m.length);\nconsole.log(m.input);\nconsole.log(Array.isArray(m));\nconsole.log(m.groups);\nconst g = \"a1b2\".match(/[0-9]/g);\nconsole.log(g.length, g.join(\",\"));\nconst s = \"a1b2\".split(/([0-9])/);\nconsole.log(s.length, s.join(\"|\"));\n",
    ),
    (
        "d0-regexp-runtime-construct",
        "const re = new RegExp(\"a+\", \"g\");\nconsole.log(re.source, re.global, re.flags);\nconsole.log(re.test(\"baaac\"), re.lastIndex);\nre.lastIndex = 0;\nconst m = re.exec(\"baaac\");\nconsole.log(m[0], m.index, re.lastIndex);\nconst r2 = new RegExp(\"(\\\\d+)\", \"i\");\nconsole.log(r2.flags);\nconsole.log(\"A12\".match(r2)[1]);\nconsole.log(RegExp(\"b\").test(\"abc\"));\nconsole.log(new RegExp(/x/).source);\nconsole.log(new RegExp(\"a.c\", \"s\").test(\"a\\nc\"));\n",
    ),
    (
        "d0-regexp-codeunit-dot",
        "console.log(\"dot-units\", \"a😀b\".match(/./g).map(x => x.length).join(\",\"));\nconsole.log(\"dot-dot\", \"a😀b\".match(/../g).map(x => x.length).join(\",\"));\nconsole.log(\"anchors\", /^/.exec(\"😀\").index, /$/.exec(\"😀\").index);\nconsole.log(\"group\", /(.)(.)/.exec(\"😀\").map(x => x.length).join(\",\"));\n",
    ),
    (
        "d0-regexp-codeunit-classes",
        "console.log(\"hs\", \"😀\".match(/[\\uD800-\\uDBFF]/)[0].length, \"😀\".match(/[\\uD800-\\uDBFF]/).index);\nconsole.log(\"ls-index\", \"a😀b\".match(/[\\uDE00]/).index);\nconsole.log(\"astral-class\", \"😀\".match(/[😀]/g).length);\nconsole.log(\"neg\", \"😀\".match(/[^\\uD800-\\uDBFF]/g).length);\nconsole.log(\"plus\", \"😀😀\".match(/😀+/g).length);\nconsole.log(\"quant2\", \"😀😀\".match(/😀{2}/));\n",
    ),
    (
        "d0-regexp-codeunit-offsets",
        "console.log(\"replace\", \"a😀b\".replace(/./g, \"X\"));\nconsole.log(\"split\", \"a😀b\".split(/./).join(\",\"), \"a😀b\".split(/./).length);\nconst r = /./g;\nconst li = [];\nr.exec(\"a😀b\"); li.push(r.lastIndex);\nr.exec(\"a😀b\"); li.push(r.lastIndex);\nconsole.log(\"lastIndex\", li.join(\",\"));\nconsole.log(\"search\", \"a😀b\".search(/b/));\n",
    ),
    (
        "d0-regexp-unicode-scalar",
        "console.log(\"u-dot\", \"a😀b\".match(/./gu).length);\nconsole.log(\"u-class\", \"😀\".match(/[\\u{1F600}]/gu)[0].length);\nconsole.log(\"u-index\", \"a😀b\".match(/b/u).index);\n",
    ),
    (
        "d0-super-accessor-receiver",
        "class Base {\n  constructor(v) { this._v = v; }\n  get val() { return this._v * 2; }\n  set val(x) { this._v = x + 1; }\n  static get kind() { return \"base:\" + this.tag; }\n}\nclass Derived extends Base {\n  constructor(v) { super(v); }\n  get val() { return super.val + 1; }\n  set val(x) { super.val = x; }\n  read() { return super.val; }\n  static get kind() { return super.kind + \"!\"; }\n}\nconst d = new Derived(10);\nconsole.log(d.val);\nd.val = 20;\nconsole.log(d.val);\nconsole.log(d.read());\nconsole.log(d._v);\nDerived.tag = \"D\";\nconsole.log(Derived.kind);\nconst desc = Object.getOwnPropertyDescriptor(Base.prototype, \"val\");\nconsole.log(desc.get.call({ _v: 5 }));\n",
    ),
    (
        "d0-static-symbol-fields",
        "const s = Symbol(\"k\");\nclass C {\n  static [s] = 41;\n  static count = 1;\n  static inc() { return this[s] + this.count; }\n  static [Symbol.toStringTag] = \"Cee\";\n}\nconsole.log(C[s]);\nconsole.log(C.inc());\nconsole.log(C[Symbol.toStringTag]);\nconsole.log(Object.prototype.toString.call(C));\nconsole.log(s in C);\nconsole.log(Object.getOwnPropertySymbols(C).length);\n",
    ),
    (
        "d0-method-names",
        "class C { m() {} static s() {} get g() { return 1; } }\nconsole.log(C.prototype.m.name, C.s.name, Object.getOwnPropertyDescriptor(C.prototype, \"g\").get.name);\nfunction f() {}\nconsole.log(f.name);\nclass Q { #p() {} f() { return this.#p.name; } }\nconsole.log(new Q().f());\n",
    ),
    (
        "d0-computed-accessor-merge",
        "const k = \"x\";\nconst o = {\n  _v: 5,\n  get [k]() { return this._v + 1; },\n  set [k](v) { this._v = v * 2; },\n  get [\"y\"]() { return 7; }\n};\nconsole.log(o.x);\no.x = 10;\nconsole.log(o.x, o._v);\nconst desc = Object.getOwnPropertyDescriptor(o, \"x\");\nconsole.log(typeof desc.get, typeof desc.set, desc.enumerable, desc.configurable);\nconst p = { [\"a\"]: 1, get [\"a\"]() { return 2; } };\nconsole.log(p.a);\nconst r = { get [\"c\"]() { return 1; }, set [\"c\"](v) { console.log(\"set\" + v); } };\nr.c = 9;\nconsole.log(r.c);\n",
    ),
    (
        "d0-math-keys",
        "console.log(Object.keys(Math).length);\nconsole.log(Math.floor(2.7), Math.floor.name, Math.max.name, Object.keys.name);\nlet n = 0;\nfor (const k in Math) { n = n + 1; }\nconsole.log(n);\nconsole.log(typeof Math.PI, Math.PI > 3.14 && Math.PI < 3.15);\nconsole.log(typeof Math.E, typeof Math.SQRT2, typeof Math.LN10);\nconsole.log(Object.prototype.hasOwnProperty.call(Math, \"random\"));\nconsole.log(Math[Symbol.toStringTag]);\n",
    ),
    (
        "d0-duplicate-object-keys",
        "const o = { a: 1, b: 2, a: 3 };\nconsole.log(o.a, o.b, Object.keys(o).join(\",\"));\nconst r = { [\"x\"]: 1, x: 2 };\nconsole.log(r.x);\nconst s = { a: 1, ...{ a: 2 }, a: 3 };\nconsole.log(s.a);\nconsole.log(JSON.stringify({ a: 1, a: 2 }));\nconst t = JSON.parse('{\"a\":1,\"a\":2}');\nconsole.log(t.a);\nconst order = [];\nconst f = (x, v) => { order.push(x); return v; };\nconst u = { a: f(\"a1\", 1), b: f(\"b\", 2), a: f(\"a2\", 3) };\nconsole.log(order.join(\",\"), Object.keys(u).join(\",\"), u.a, u.b);\n",
    ),
    (
        "d0-async-forof-close-break-throw",
        "async function f() {\n  let i = 0;\n  const log = [];\n  const it = {\n    next() { i = i + 1; return { value: i, done: i > 3 }; },\n    return() { log.push(\"ret\" + i); return { done: true }; },\n    [Symbol.iterator]() { return this; }\n  };\n  for (const v of it) { await 0; log.push(\"v\" + v); if (v === 2) { break; } }\n  let j = 0;\n  const it2 = {\n    next() { j = j + 1; return { value: j, done: j > 3 }; },\n    return() { log.push(\"ret2-\" + j); return { done: true }; },\n    [Symbol.iterator]() { return this; }\n  };\n  try { for (const w of it2) { await 0; if (w === 2) { throw new Error(\"boom\"); } } } catch (e) { log.push(\"caught:\" + e.message); }\n  return log.join(\"|\");\n}\nf().then((x) => console.log(x));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-async-try-finally-nested",
        "const log = [];\nasync function g() {\n  let r = \"\";\n  try {\n    try { await 0; log.push(\"a\"); r = \"ret\"; }\n    finally { await 0; log.push(\"inner\"); }\n  } finally { await 0; log.push(\"outer\"); }\n  return r;\n}\nasync function h() {\n  try { await 0; throw new Error(\"e\"); }\n  finally { await 0; log.push(\"hfin\"); }\n}\nasync function k() {\n  for (const x of [1, 2]) {\n    try { await 0; if (x === 2) { continue; } log.push(\"body\" + x); }\n    finally { log.push(\"fin\" + x); await 0; }\n  }\n  return \"done\";\n}\nasync function seq() {\n  const r = await g();\n  log.push(\"got:\" + r);\n  try { await h(); } catch (e) { log.push(\"hcaught:\" + e.message); }\n  log.push(await k());\n  console.log(log.join(\"|\"));\n}\nseq();\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-buffer-legacy-forms",
        "console.log(Buffer(\"abc\").toString());\nconsole.log(Buffer([1, 2, 300]).toString(\"hex\"));\nconsole.log(Buffer(3).length);\nconsole.log(Buffer(\"ab\", \"hex\").toString(\"hex\"));\nconsole.log(Buffer(Buffer.from([7, 8])).toString(\"hex\"));\nconsole.log(Buffer(new ArrayBuffer(4)).length);\nconsole.log(new Buffer([1, 2, 300]).toString(\"hex\"));\ntry { Buffer(null); } catch (e) { console.log(e.name); }\n",
    ),
    (
        "d0-buffer-byteoffset-views",
        "const b = Buffer.from([1, 2, 3, 4, 5]);\nconst v = b.subarray(1, 4).subarray(1);\nconsole.log(v.byteLength, v.buffer === b.buffer, v.byteOffset - b.byteOffset);\nconst ab = new ArrayBuffer(8);\nconst w1 = Buffer.from(ab, 2, 3);\nconst w2 = Buffer.from(ab);\nw1[0] = 77;\nconsole.log(w2[2], w1.byteOffset, w1.buffer === ab);\ntry { Buffer.from(ab, 9); } catch (e) { console.log(e.name); }\ntry { Buffer.from(ab, 2, 7); } catch (e) { console.log(e.name); }\nconst src = Buffer.from([1, 2, 3]);\nconst cp = Buffer.from(src);\nsrc[0] = 99;\nconsole.log(cp.toString(\"hex\"));\nconst u = new Uint8Array([1, 2, 3, 4, 5]);\nconst us = u.subarray(1, 3);\nconsole.log(us.byteOffset, us.byteLength, us.buffer === u.buffer);\n",
    ),
    (
        "d0-buffer-concat",
        "console.log(Buffer.concat([Buffer.from([1, 2]), Buffer.from([3])]).toString(\"hex\"));\nconsole.log(Buffer.concat([Buffer.from([1, 2]), Buffer.from([3])], 5).toString(\"hex\"));\nconsole.log(Buffer.concat([Buffer.from([1, 2]), Buffer.from([3])], 2).toString(\"hex\"));\nconsole.log(Buffer.concat([new Uint8Array([1, 2]), Buffer.from([3])]).toString(\"hex\"));\nconsole.log(Buffer.concat([], 3).length);\ntry { Buffer.concat([Buffer.from([1])], -1); } catch (e) { console.log(e.name); }\nconst parts = [Buffer.from(\"ab\"), Buffer.from(\"cd\")];\nconst joined = Buffer.concat(parts);\nparts[0][0] = 122;\nconsole.log(joined.toString(), parts[0].toString());\n",
    ),
    // Batch PAH55: D0-supported PAH55 surface pinned against Node.
    // Proxy get/set/has/apply, async function declarations and class
    // methods, Error cause/stack shape (head + named JS frames, no
    // source positions),
    // BigInt toString radix, array HOFs on array-like receivers, and
    // strict primitive this in accessors/setters. Not pinned, recorded:
    // sloppy this boxing is unobservable here (the Node oracle runs ESM,
    // always strict, and D0 lacks the Function constructor); Error
    // subclass super(message) loses message/stack on D0; async
    // immediate-rejection interleaving differs from Node; codePointAt
    // locals are rejected by the sealed tier (not D0); ESM strictness
    // is a module-loading concern; D1 shapes and VoidNum are not D0.
    (
        "d0-async-fn-decl-order",
        "async function f(x) {\n  const a = await Promise.resolve(x + 1);\n  const b = await (x + 2);\n  return a * 10 + b;\n}\nf(1).then((v) => console.log(\"got:\" + v));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-async-fn-try-catch-chain",
        "async function safe(x) {\n  let r;\n  try { if (x < 0) { throw new Error(\"neg\"); } r = \"ok:\" + (await x); }\n  catch (e) { r = \"err:\" + e.message; }\n  return r;\n}\nsafe(5).then((v) => { console.log(v); return safe(-1); }).then((v) => console.log(v));\n",
    ),
    (
        "d0-async-class-methods",
        "class C {\n  constructor(n) { this.n = n; }\n  async inc() { const v = await this.n; return v + 1; }\n  static async twice(x) { return (await x) * 2; }\n}\nnew C(41).inc().then((v) => console.log(\"inc:\" + v));\nC.twice(21).then((v) => console.log(\"twice:\" + v));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-proxy-get-set",
        "const target = { x: 1 };\nconst log = [];\nconst p = new Proxy(target, {\n  get(t, k) { log.push(\"get:\" + String(k)); return t[k]; },\n  set(t, k, v) { log.push(\"set:\" + String(k) + \"=\" + v); t[k] = v; return true; }\n});\nconsole.log(p.x);\np.y = 5;\nconsole.log(target.y);\nconsole.log(p.y);\nconsole.log(log.join(\",\"));\n",
    ),
    (
        "d0-proxy-has-symbol",
        "const s = Symbol(\"s\");\nconst target = { [s]: 1, a: 2 };\nconst p = new Proxy(target, {\n  has(t, k) { return typeof k === \"symbol\" ? s in t : k in t && t[k] > 1; }\n});\nconsole.log(s in p);\nconsole.log(\"a\" in p);\nconsole.log(\"b\" in p);\n",
    ),
    (
        "d0-proxy-apply",
        "function add(a, b) { return a + b; }\nconst p = new Proxy(add, {\n  apply(t, thisArg, args) { console.log(\"apply:\" + args.length + \":\" + (thisArg ? thisArg.tag : \"-\")); return t.apply(thisArg, args) * 2; }\n});\nconsole.log(p(2, 3));\nconsole.log(p(4, 5));\n",
    ),
    (
        "d0-proxy-array-traps",
        "const arr = [1, 2, 3];\nconst p = new Proxy(arr, {\n  get(t, k) { if (k === \"sum\") { return t.reduce((a, b) => a + b, 0); } return t[k]; },\n  set(t, k, v) { t[k] = v * 10; return true; }\n});\np[0] = 4;\nconsole.log(p[0], p.sum, p.length);\nconsole.log(arr.join(\",\"));\n",
    ),
    (
        "d0-error-cause-stack",
        "const e = new Error(\"outer\", { cause: new Error(\"inner\") });\nconsole.log(e.message);\nconsole.log(e.cause.message);\nconsole.log(e.cause instanceof Error);\nconsole.log(typeof e.stack);\nconsole.log(e.stack.split(\"\\n\")[0]);\nfunction boom() { throw new Error(\"deep\"); }\ntry { boom(); } catch (err) {\n  console.log(err.stack.split(\"\\n\")[0]);\n  console.log(err.stack.length > err.stack.split(\"\\n\")[0].length);\n}\nconsole.log(\"cause\" in new Error(\"plain\"));\nconsole.log(new Error(\"plain\").cause);\n",
    ),
    (
        "d0-error-stack-named-frames",
        "function frames(e) {\n  const lines = e.stack.split(\"\\n\");\n  const out = [];\n  for (let i = 1; i < lines.length; i++) {\n    const t = lines[i].trim();\n    if (t.slice(0, 3) !== \"at \") { continue; }\n    let s = t.slice(3);\n    const p = s.indexOf(\" (\");\n    if (p >= 0) { s = s.slice(0, p); }\n    if (s === \"<anonymous>\") { break; }\n    if (s.indexOf(\":\") >= 0) { break; }\n    out.push(s);\n  }\n  return out.join(\"|\");\n}\nfunction inner() { return new Error(\"deep\"); }\nfunction outer() { return inner(); }\nconst e = outer();\nconsole.log(frames(e));\nconst lines = e.stack.split(\"\\n\");\nconsole.log(lines[0]);\nconsole.log(lines[1].slice(0, 12));\n",
    ),
    (
        "d0-error-stack-recursion-cap",
        "function rec(n) { if (n === 0) { return new Error(\"deep\"); } return rec(n - 1); }\nconst e = rec(15);\nconst lines = e.stack.split(\"\\n\");\nconsole.log(lines.length);\nconst out = [];\nfor (let i = 1; i < lines.length; i++) {\n  let s = lines[i].trim().slice(3);\n  const p = s.indexOf(\" (\");\n  if (p >= 0) { s = s.slice(0, p); }\n  out.push(s);\n}\nconsole.log(out.join(\"|\"));\n",
    ),
    (
        "d0-error-cause-chain",
        "const root = new Error(\"root\");\nconst mid = new Error(\"mid\", { cause: root });\nconst top = new Error(\"top\", { cause: mid });\nconsole.log(top.cause.cause.message);\nconsole.log(top.cause.cause === root);\nconst t = new TypeError(\"bad\", { cause: \"why\" });\nconsole.log(t.name, t.message, t.cause);\nconsole.log(typeof t.stack, t.stack.split(\"\\n\")[0]);\n",
    ),
    (
        "d0-bigint-tostring-radix",
        "console.log((255n).toString(16));\nconsole.log((255n).toString(2));\nconsole.log((-255n).toString(16));\nconsole.log((35n).toString(36));\nconsole.log((0n).toString(7));\nconsole.log((10n).toString());\nconsole.log((10n).toString(10));\nconsole.log((123456789012345678901234567890n).toString(36));\n",
    ),
    (
        "d0-arraylike-hofs",
        "const al = { 0: 1, 1: 2, 2: 3, length: 3 };\nconsole.log(Array.prototype.map.call(al, (x) => x * 2).join(\",\"));\nconsole.log(Array.prototype.filter.call(al, (x) => x > 1).join(\",\"));\nconsole.log(Array.prototype.reduce.call(al, (a, b) => a + b));\nconsole.log(Array.prototype.reduceRight.call(al, (a, b) => a - b));\nlet acc = [];\nArray.prototype.forEach.call(al, (x, i) => acc.push(i + \"=\" + x));\nconsole.log(acc.join(\";\"));\nconsole.log(Array.prototype.some.call(al, (x) => x === 3));\nconsole.log(Array.prototype.every.call(al, (x) => x < 3));\nconsole.log(Array.prototype.map.call(al, (x) => x + 10).join(\"+\"));\n",
    ),
    (
        "d0-arraylike-hofs-thisarg-holes",
        "const al = { 0: \"a\", 1: \"b\", length: 2 };\nconst ctx = { k: \"!\" };\nconsole.log(Array.prototype.map.call(al, function (v) { return v + this.k; }, ctx).join(\"\"));\nconsole.log(Array.prototype.map.call(al, (v, i) => v + i).join(\"\"));\nconst sparse = { length: 3, 1: 9 };\nconst seen = [];\nArray.prototype.forEach.call(sparse, (v, i) => seen.push(i + \":\" + v));\nconsole.log(seen.join(\",\"));\nconsole.log(Array.prototype.reduce.call(sparse, (a, b) => a + b, 100));\n",
    ),
    (
        "d0-primitive-this-descriptor-call",
        "const o = {};\nObject.defineProperty(o, \"v\", { get: function () { \"use strict\"; return typeof this + \":\" + this; } });\nconst g = Object.getOwnPropertyDescriptor(o, \"v\").get;\nconsole.log(g.call(3));\nconsole.log(g.call(\"x\"));\nconsole.log(g.call(true));\nconsole.log(g.call(null));\nconsole.log(g.call(undefined));\n",
    ),
    (
        "d0-primitive-this-accessor",
        "const g = Object.getOwnPropertyDescriptor({ get v() { \"use strict\"; return typeof this + \":\" + this.length; } }, \"v\").get;\nconsole.log(g.call(\"abc\"));\nconsole.log(g.call([1, 2]));\nconst s = Object.getOwnPropertyDescriptor({ get v() { \"use strict\"; return typeof this; } }, \"v\").get;\nconsole.log(s.call(1));\nconsole.log(s.call(false));\n",
    ),
    (
        "d0-primitive-this-setter",
        "const o = {};\nObject.defineProperty(o, \"v\", {\n  get: function () { \"use strict\"; return typeof this; },\n  set: function (x) { \"use strict\"; console.log(\"set:\" + typeof this + \":\" + x); }\n});\nconst d = Object.getOwnPropertyDescriptor(o, \"v\");\nconsole.log(d.get.call(5));\nd.set.call(7, \"x\");\nd.set.call(\"s\", 1);\nconst p = {};\nObject.defineProperty(p, \"w\", { set: function (x) { \"use strict\"; console.log(\"strict:\" + typeof this + \":\" + this + \":\" + x); } });\nObject.getOwnPropertyDescriptor(p, \"w\").set.call(9, \"y\");\n",
    ),
    // Batch PAH56: D0 surface pinned against Node for the swarm-10
    // features (codePointAt markers through fields/elements, exact
    // NaN vs undefined, Proxy revocable + descriptor/integrity traps,
    // Error subclass message/cause, wrapper prototypes, object
    // literal inherited props, JSON replacer arrays/reviver, generic
    // sort/copy on array-likes, String-wrapper HOF third arg, BigInt
    // radix, async declaration finally, try/finally completion).
    // Skipped, not D0: the T0-only throw/try/finally TIR surface (LIR
    // rejects it; D0's own completion handling is pinned below) and
    // D1-only RegExp runtime flag validation / try-finally lowering.
    // Dropped candidates: String-wrapper method calls (s.slice Errs:
    // "no method slice"), Array.prototype.join as a first-class
    // function (only HOF statics are exposed on array-likes), return
    // inside an awaited try body (unsupported), and mixed async
    // chains (D0 interleaves a pending await continuation after an
    // immediate rejection where Node runs it before).
    (
        "d0-codepointat-fields-elements",
        "const s = \"a🙂b\";\nconst o = { cp: s.codePointAt(1), tail: s.codePointAt(2), arr: [s.codePointAt(0), s.codePointAt(3)] };\nconst nested = [[s.codePointAt(1)]];\nconsole.log(o.cp, o.tail, o.arr[0], o.arr[1], nested[0][0]);\nconsole.log([s.codePointAt(2), s.codePointAt(9)].join(\",\"));\n",
    ),
    (
        "d0-nan-vs-undefined-join",
        "const a = [NaN, undefined, null, -NaN, 0/0];\nconsole.log(a.join(\",\"));\nconsole.log([NaN].join(\"|\"), [undefined].join(\"|\"), [null].join(\"|\"));\nconst o = { n: NaN, u: undefined };\nconsole.log(o.n, o.u);\nconsole.log(String(NaN), String(undefined));\nconsole.log(Number.isNaN(NaN), NaN === undefined);\n",
    ),
    (
        "d0-proxy-revocable-descriptor-traps",
        "const target = { x: 1 };\nconst { proxy, revoke } = Proxy.revocable(target, {\n  getOwnPropertyDescriptor(t, k) { console.log(\"gopd:\" + String(k)); return Reflect.getOwnPropertyDescriptor(t, k); },\n  defineProperty(t, k, d) { console.log(\"def:\" + String(k) + \"=\" + d.value); return Reflect.defineProperty(t, k, d); },\n  deleteProperty(t, k) { console.log(\"del:\" + String(k)); return Reflect.deleteProperty(t, k); },\n  isExtensible(t) { console.log(\"ext\"); return Reflect.isExtensible(t); },\n  preventExtensions(t) { console.log(\"prevent\"); return Reflect.preventExtensions(t); }\n});\nconsole.log(Object.keys(proxy).join(\",\"));\nconsole.log(Object.getOwnPropertyDescriptor(proxy, \"x\").value);\nObject.defineProperty(proxy, \"y\", { value: 2, enumerable: true, configurable: true, writable: true });\nconsole.log(proxy.y);\nconsole.log(delete proxy.y);\nconsole.log(Object.isExtensible(proxy));\nObject.preventExtensions(proxy);\nconsole.log(Object.isExtensible(proxy));\nrevoke();\ntry { Object.keys(proxy); } catch (e) { console.log(e.name + \":\" + (e instanceof TypeError)); }\ntry { proxy.x = 5; } catch (e) { console.log(e.name); }\n",
    ),
    (
        "d0-error-subclass-message-cause",
        "class MyErr extends Error {\n  constructor(msg, cause) { super(msg, { cause }); this.name = \"MyErr\"; }\n}\nconst inner = new Error(\"inner\");\nconst e = new MyErr(\"outer\", inner);\nconsole.log(e.name, e.message, e.cause === inner, e.cause.message);\nconsole.log(e instanceof MyErr, e instanceof Error);\nclass Plain extends Error {}\nconst p = new Plain(\"plain\");\nconsole.log(p.name, p.message, p instanceof Error, p.cause);\nconsole.log(typeof p.stack, p.stack.split(\"\\n\")[0]);\n",
    ),
    (
        "d0-wrapper-prototypes",
        "const n = new Number(7);\nconst s = new String(\"ab\");\nconst b = new Boolean(false);\nconsole.log(Object.getPrototypeOf(n) === Number.prototype);\nconsole.log(Object.getPrototypeOf(s) === String.prototype);\nconsole.log(Object.getPrototypeOf(b) === Boolean.prototype);\nconsole.log(n + 1, s + \"c\", b ? \"t\" : \"f\");\nconsole.log(n.valueOf(), s.valueOf(), b.valueOf());\nconsole.log((5).constructor === Number);\nconsole.log(Number.prototype.toString.call(255, 16));\nconsole.log(s.length, s[0], s[1]);\nconsole.log(Object.prototype.toString.call(n), Object.prototype.toString.call(s), Object.prototype.toString.call(b));\nconsole.log(typeof n, typeof s, typeof b);\nconsole.log(Number.prototype.valueOf.call(9));\nconsole.log(Boolean.prototype.toString.call(true));\nconsole.log(String.prototype.valueOf.call(\"zz\"));\n",
    ),
    (
        "d0-object-literal-inherited-props",
        "Object.prototype.inherited = 41;\nObject.defineProperty(Object.prototype, \"gv\", { get: function () { return this.own + 100; }, configurable: true });\nObject.defineProperty(Object.prototype, \"sv\", { set: function (v) { this.own = v * 2; }, configurable: true });\nconst lit = { own: 1 };\nconsole.log(lit.inherited + lit.own);\nconsole.log(\"inherited\" in lit, lit.gv);\nlit.sv = 21;\nconsole.log(lit.own);\nconst ks = [];\nfor (const k in lit) { ks.push(k); }\nconsole.log(ks.sort().join(\",\"));\nconst proto = { viaCreate: 7 };\nconst made = Object.create(proto);\nmade.own = 2;\nconsole.log(made.viaCreate, made.inherited, made.gv);\ndelete Object.prototype.inherited;\ndelete Object.prototype.gv;\ndelete Object.prototype.sv;\nconsole.log(lit.inherited);\n",
    ),
    (
        "d0-json-replacer-array-reviver",
        "const o = { a: 1, b: 2, c: { a: 3, d: 4 } };\nconsole.log(JSON.stringify(o, [\"a\", \"c\"]));\nconsole.log(JSON.stringify(o, [\"b\", \"c\"]));\nconsole.log(JSON.stringify({ x: 1, y: 2 }, [\"y\"]));\nconst parsed = JSON.parse('{\"x\":1,\"y\":{\"z\":2},\"drop\":3}', function (k, v) {\n  if (k === \"drop\") { return undefined; }\n  if (typeof v === \"number\") { return v * 10; }\n  return v;\n});\nconsole.log(parsed.x, parsed.y.z, \"drop\" in parsed, Object.keys(parsed).length);\nconst holder = JSON.parse('{\"a\":{\"b\":1}}', function (k, v) { if (k === \"b\") { console.log(typeof this, this.a ? \"hasA\" : \"noA\"); } return v; });\nconsole.log(holder.a.b);\nconsole.log(JSON.parse('5', (k, v) => k === \"\" ? v + 1 : v));\n",
    ),
    (
        "d0-generic-sort-array-like",
        "const al = { 0: 3, 1: 1, 2: 2, length: 3 };\nconst r = Array.prototype.sort.call(al);\nconsole.log(r === al, al[0], al[1], al[2]);\nconsole.log(Array.prototype.map.call(al, (x) => x).join(\",\"));\nconst holes = { length: 4, 0: \"b\", 2: \"a\", 3: \"c\" };\nArray.prototype.sort.call(holes);\nconsole.log(Array.prototype.map.call(holes, (x) => String(x)).join(\"|\"), 1 in holes, 3 in holes);\nconst s = { length: 3, 0: 10, 1: 2, 2: 33 };\nArray.prototype.sort.call(s, (x, y) => x - y);\nconsole.log(Array.prototype.map.call(s, (x) => x).join(\",\"));\nconst toS = Array.prototype.toSorted.call({ 0: 2, 1: 1, length: 2 });\nconsole.log(Array.isArray(toS), toS.join(\",\"));\nconst rev = Array.prototype.toReversed.call({ 0: \"a\", 1: \"b\", length: 2 });\nconsole.log(Array.isArray(rev), rev.join(\",\"));\nconst sp = Array.prototype.toSpliced.call({ 0: 1, 1: 2, 2: 3, length: 3 }, 1, 1, 9);\nconsole.log(sp.join(\",\"));\nconst w = Array.prototype.with.call({ 0: 1, 1: 2, length: 2 }, 1, 7);\nconsole.log(w.join(\",\"));\n",
    ),
    (
        "d0-hof-string-third-arg",
        "Array.prototype.map.call(\"ab\", function (v, i, arr) {\n  return i + \":\" + v + \":\" + (typeof arr) + \":\" + (arr instanceof String) + \":\" + Object.prototype.toString.call(arr);\n}).forEach((x) => console.log(x));\nconst seen = [];\nArray.prototype.forEach.call(\"xy\", (v, i, arr) => seen.push(arr === \"xy\" ? \"prim\" : \"obj\"));\nconsole.log(seen.join(\",\"));\nconsole.log(Array.prototype.reduce.call(\"abc\", (a, c) => a + c.toUpperCase(), \"\"));\nconsole.log(Array.prototype.filter.call(\"a1b2\", (c) => c >= \"a\").join(\",\"));\n",
    ),
    (
        "d0-bigint-method-radix",
        "console.log((255n).toString(16));\nconsole.log((123456789012345678901234567890n).toString(36));\nconsole.log((0n).toString(36));\nconsole.log((-1n).toString(2));\nconsole.log(BigInt.prototype.toString.call(35n, 36));\nconsole.log((10n).toString(2), (10n).toString(8), (10n).toString());\ntry { (1n).toString(1); } catch (e) { console.log(e.name); }\ntry { (1n).toString(37); } catch (e) { console.log(e.name); }\nconsole.log(Object.prototype.toString.call(1n));\nconsole.log(BigInt(\"0xff\"));\nconsole.log((10n).valueOf());\n",
    ),
    (
        "d0-async-finally-await-chain",
        "async function f(x) {\n  let r;\n  try { r = await Promise.resolve(x); } finally { console.log(\"fin:\" + x); }\n  return r + 1;\n}\nf(1).then((v) => { console.log(\"then:\" + v); return f(10); }).then((v) => console.log(\"then2:\" + v));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-async-finally-throw",
        "async function g() {\n  try { throw new Error(\"boom\"); } finally { console.log(\"fin2\"); }\n}\ng().catch((e) => console.log(\"catch:\" + e.message));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-try-finally-completion",
        "function f() {\n  const log = [];\n  try {\n    try { return \"ret\"; } finally { log.push(\"fin1\"); }\n  } finally { log.push(\"fin2\"); console.log(log.join(\",\")); }\n}\nconsole.log(f());\nfunction g() {\n  for (let i = 0; i < 3; i++) {\n    try { if (i === 1) { continue; } if (i === 2) { break; } console.log(\"body:\" + i); } finally { console.log(\"f:\" + i); }\n  }\n  return \"done\";\n}\nconsole.log(g());\nfunction h() {\n  try { throw new Error(\"e1\"); } catch (e) { return \"caught:\" + e.message; } finally { console.log(\"f3\"); }\n}\nconsole.log(h());\n",
    ),
    // Batch PAH57: D0-supported PAH57 surface pinned against Node.
    // Generator next/yield/yield*/return/throw/finally/for-of, console
    // inspect of arrays/objects, non-unicode regex code units, class
    // super logical/update and computed names, Buffer numeric
    // accessors, Proxy @@hasInstance/Array.isArray, and async return
    // through an awaited finally. Typed coverage is skipped in this
    // worktree (tsgo absent). Dropped, recorded: circular and
    // null-prototype inspect notation, the generator toString tag,
    // spreading a non-array iterable, combined async interleaving
    // across several pending chains, and a Proxy get trap over a
    // non-configurable own @@hasInstance.
    (
        "d0-console-inspect-array",
        "console.log([1, \"a\", [2, { b: 3 }]]);\nconsole.log([, 1, undefined, null]);\nconsole.log([\"x\\ny\", \"z\"]);\nconsole.log([]);\nconsole.log([true, false, 0, -0, NaN]);\n",
    ),
    (
        "d0-console-inspect-object",
        "console.log({ a: 1, b: { c: [1, 2] }, d: \"s\" });\nconsole.log({});\nconsole.log({ x: undefined, y: null, z: [ ] });\n",
    ),
    (
        "d0-gen-next-yield",
        "function* g() {\n  console.log(\"start\");\n  const a = yield 1;\n  console.log(\"got:\" + a);\n  const b = yield a + 1;\n  return b * 2;\n}\nconst it = g();\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next(10)));\nconsole.log(JSON.stringify(it.next(4)));\nconsole.log(JSON.stringify(it.next(99)));\n",
    ),
    (
        "d0-gen-yield-delegate",
        "function* inner() { yield \"i1\"; yield \"i2\"; return \"iret\"; }\nfunction* outer() {\n  const r = yield* inner();\n  console.log(\"r:\" + r);\n  yield* [10, 20];\n  yield* \"ab\";\n}\nconst vals = [];\nfor (const v of outer()) { vals.push(v); }\nconsole.log(vals.join(\",\"));\nconst it = outer();\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\n",
    ),
    (
        "d0-gen-return-finally",
        "function* g() {\n  try {\n    try { yield 1; yield 2; }\n    finally { console.log(\"inner-fin\"); }\n  } finally { console.log(\"outer-fin\"); }\n  yield 3;\n}\nconst it = g();\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.return(9)));\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\nfunction* e() { try { yield 1; } finally { console.log(\"closed\"); } }\nconst it2 = e();\nit2.next();\nit2.return(7);\nconsole.log(\"done\");\n",
    ),
    (
        "d0-gen-throw-catch-finally",
        "function* h() {\n  try {\n    yield 1;\n  } catch (e) {\n    console.log(\"caught:\" + e.message);\n    yield 2;\n  } finally {\n    console.log(\"fin\");\n  }\n  yield 3;\n}\nconst it = h();\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.throw(new Error(\"boom\"))));\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\n",
    ),
    (
        "d0-gen-iterator-protocol",
        "function* g() { yield 1; }\nconst it = g();\nconsole.log(typeof it.next, typeof it.return, typeof it.throw);\nconsole.log(it[Symbol.iterator]() === it);\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\n",
    ),
    (
        "d0-gen-forof",
        "function* g() {\n  try {\n    for (let i = 0; i < 3; i++) { yield i; }\n  } finally { console.log(\"closed\"); }\n}\nfor (const v of g()) { console.log(\"v\" + v); if (v === 1) { break; } }\nfunction* h() { for (const x of [1, 2, 3]) { yield x * 10; } }\nfor (const v of h()) { console.log(v); }\n",
    ),
    (
        "d0-regex-codeunit-match-index",
        "const s = \"\\ud83d\\ude00x\\ud83d\\ude00\";\nconst re = /./g;\nlet m;\nconst out = [];\nwhile ((m = re.exec(s)) !== null) { out.push(m.index + \":\" + m[0].length); }\nconsole.log(out.join(\",\"), s.length);\nconsole.log(s.match(/\\ud83d\\ude00/g).length);\nconsole.log(s.match(/[\\uD800-\\uDBFF]/g).length, s.match(/[\\uDE00]/).index);\nconsole.log(s.replace(/x/, \"y\"), s.indexOf(\"x\"));\nconsole.log(/\\ud83d/.test(s), /^..$/.test(\"\\ud83d\\ude00\"));\n",
    ),
    (
        "d0-class-super-logical-update",
        "class A { get v() { return 5; } }\nA.prototype.c = 0;\nA.prototype.n = 10;\nclass B extends A {\n  m() { return super.v && super.v + 1; }\n  z() { return super.c || \"fallback\"; }\n  inc() { return super.n++; }\n  pre() { return --super.n; }\n}\nconst b = new B();\nconsole.log(b.m());\nconsole.log(b.z());\nconsole.log(b.inc(), b.n, A.prototype.n);\nconsole.log(b.pre(), b.n, A.prototype.n);\n",
    ),
    (
        "d0-class-computed-names",
        "const k = \"he\" + \"llo\";\nconst sym = Symbol(\"s\");\nclass C {\n  [k]() { return 1; }\n  static [k + \"S\"] = 2;\n  get [k + \"G\"]() { return 3; }\n  [sym]() { return 4; }\n  [Symbol.iterator]() { return [7].values(); }\n}\nconst c = new C();\nconsole.log(c.hello(), C.helloS, c.helloG, c[sym]());\nconsole.log(Object.getOwnPropertyNames(C.prototype).join(\",\"));\nconsole.log(Object.getOwnPropertySymbols(C.prototype).length);\nconsole.log(JSON.stringify(c[Symbol.iterator]().next()));\nfor (const v of c) { console.log(v); }\n",
    ),
    (
        "d0-buffer-numeric-accessors",
        "const b = Buffer.from([1, 2, 3, 4]);\nb[0] = 255;\nconsole.log(b[0], b.readUInt8(0));\nb.writeUInt16LE(513, 1);\nconsole.log(b[1], b[2], b.readUInt16LE(1), b.readUInt16BE(1));\nb.writeInt8(-1, 0);\nconsole.log(b[0], b.readInt8(0));\nb[3] = 256;\nconsole.log(b[3]);\nconsole.log(b[9], b[\"1\"], b.length);\nconst u = new Uint8Array(2);\nu[0] = 7;\nconsole.log(u[0], u[1]);\n",
    ),
    (
        "d0-proxy-hasinstance",
        "function F() {}\nObject.defineProperty(F, Symbol.hasInstance, { value: (x) => typeof x === \"number\", configurable: true });\nconsole.log(1 instanceof F, \"x\" instanceof F);\nconst P = new Proxy(F, { get(t, k, r) { if (k === Symbol.hasInstance) { return (x) => x === \"special\"; } return Reflect.get(t, k, r); } });\nconsole.log(\"special\" instanceof P, 1 instanceof P);\nclass K {}\nconsole.log({} instanceof K, new K() instanceof K);\n",
    ),
    (
        "d0-proxy-isarray",
        "const arr = [1, 2];\nconsole.log(Array.isArray(arr));\nconsole.log(Array.isArray(new Proxy(arr, {})));\nconsole.log(Array.isArray(new Proxy({ length: 0 }, {})));\nconst revoked = Proxy.revocable([], {});\nconsole.log(Array.isArray(revoked.proxy));\nrevoked.revoke();\ntry { Array.isArray(revoked.proxy); } catch (e) { console.log(e.name); }\nconsole.log(Array.isArray({ [Symbol.toStringTag]: \"Array\" }));\nconsole.log(Array.isArray(new Proxy(function () {}, {})));\n",
    ),
    (
        "d0-async-return-finally",
        "async function f() {\n  try { return 1; } finally { await Promise.resolve(); console.log(\"fin1\"); }\n}\nf().then((v) => console.log(\"v:\" + v));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-async-throw-awaited-finally",
        "async function h() {\n  try { throw new Error(\"x\"); } finally { await 0; console.log(\"fin2\"); }\n}\nh().catch((e) => console.log(\"err:\" + e.message));\nconsole.log(\"sync\");\n",
    ),
    (
        "d0-array-find-hofs",
        "const a = [5, 12, 8, 130, 44];\nconsole.log(a.find((x) => x > 10));\nconsole.log(a.findIndex((x) => x > 10));\nconsole.log(a.findLast((x) => x > 10));\nconsole.log(a.findLastIndex((x) => x > 10));\nconsole.log(a.find((x) => x > 999));\nconsole.log(a.findLastIndex((x) => x > 999));\nconsole.log(a.some((x) => x > 100));\nconsole.log(a.every((x) => x > 0));\nconsole.log(a.flatMap((x) => [x, x * 2]).join(\",\"));\n",
    ),
    (
        "d0-array-at-flat",
        "const a = [10, 20, 30];\nconsole.log(a.at(0), a.at(-1), a.at(9));\nconsole.log([1, [2, [3, [4]]]].flat().join(\",\"));\nconsole.log([1, [2, [3, [4]]]].flat(2).join(\",\"));\nconsole.log([1, [2, [3, [4]]]].flat(Infinity).join(\",\"));\nconsole.log([1, 2, 3].flatMap((x) => x % 2 ? [] : [x, x]).join(\",\"));\nconsole.log(\"route\".at(-1), \"route\".at(0));\n",
    ),
    (
        "d0-object-assign-entries",
        "const t = {a: 1};\nconst r = Object.assign(t, {b: 2}, {a: 3, c: 4});\nconsole.log(r === t, JSON.stringify(t));\nconsole.log(Object.entries({x: 1, y: 2}).map((e) => e[0] + \"=\" + e[1]).join(\";\"));\nconsole.log(JSON.stringify(Object.fromEntries([[\"a\", 1], [\"b\", 2]])));\nconsole.log(Object.fromEntries(new Map([[\"m\", 9]])).m);\nconst dst = Object.assign({}, {p: 1}, null, undefined);\nconsole.log(JSON.stringify(dst));\n",
    ),
    (
        "d0-number-methods",
        "console.log(Number.isInteger(5), Number.isInteger(5.5), Number.isInteger(\"5\"));\nconsole.log(Number.isFinite(1), Number.isFinite(Infinity), Number.isFinite(NaN));\nconsole.log(Number.isSafeInteger(2 ** 53), Number.isSafeInteger(2 ** 53 - 1));\nconsole.log(Number.MAX_SAFE_INTEGER, Number.MIN_SAFE_INTEGER);\nconsole.log(Number.parseInt(\"42px\"), Number.parseFloat(\"3.14x\"));\nconsole.log((1234.5678).toFixed(2), (2.5).toFixed(0), (1.005).toFixed(2));\nconsole.log((255).toString(16), (10).toString(2));\nconsole.log(Number(\"  12  \"), Number(\"\"), Number(\"x\"));\n",
    ),
    (
        "d0-math-rounding",
        "console.log(Math.round(2.5), Math.round(-2.5), Math.round(-0.5));\nconsole.log(Object.is(Math.round(-0.5), -0));\nconsole.log(Math.sign(-3), Math.sign(0), Object.is(Math.sign(-0), -0), Math.sign(4));\nconsole.log(Math.trunc(4.9), Math.trunc(-4.9));\nconsole.log(Math.imul(3, 4), Math.imul(-5, 12), Math.imul(0xffffffff, 5));\nconsole.log(Math.clz32(1), Math.clz32(0), Math.clz32(0x80000000));\nconsole.log(Math.fround(1.337), Math.fround(1.5));\n",
    ),
    (
        "d0-string-repeat-pad",
        "console.log(\"ab\".repeat(3));\nconsole.log(\"x\".repeat(0));\nconsole.log(\"5\".padStart(3, \"0\"));\nconsole.log(\"5\".padEnd(3, \"0\"));\nconsole.log(\"abc\".padStart(2, \"0\"));\nconsole.log(\"abc\".padStart(6, \"ab\"));\nconsole.log(\"abc\".padEnd(6));\nconsole.log(\"route\".at(-2));\ntry { \"ab\".repeat(-1); } catch (e) { console.log(e.name); }\n",
    ),
    (
        "d0-symbol-registry",
        "const a = Symbol.for(\"shared\");\nconst b = Symbol.for(\"shared\");\nconsole.log(a === b);\nconsole.log(Symbol.keyFor(a));\nconsole.log(Symbol.keyFor(Symbol(\"local\")));\nconsole.log(a.description);\nconsole.log(String(Symbol(\"desc\")));\nconsole.log(typeof Symbol.for(\"x\"));\nconsole.log(a === Symbol.for(\"other\"));\n",
    ),
    (
        "d0-regexp-sticky",
        "const re = /[0-9]+/y;\nconsole.log(re.sticky, re.flags);\nre.lastIndex = 1;\nconst m = re.exec(\"a12b34\");\nconsole.log(m[0], m.index, re.lastIndex);\nconst m2 = re.exec(\"a12b34\");\nconsole.log(m2 === null, re.lastIndex);\nconst re2 = /a/y;\nconsole.log(re2.test(\"ba\"), re2.lastIndex);\nre2.lastIndex = 1;\nconsole.log(re2.test(\"ba\"), re2.lastIndex);\n",
    ),
    (
        "d0-array-from",
        "console.log(Array.from(\"abc\").join(\",\"));\nconsole.log(Array.from([1, 2, 3], (x) => x * 2).join(\",\"));\nconsole.log(Array.from(new Set([1, 2, 2, 3])).join(\",\"));\nconsole.log(Array.from({length: 3, 0: \"a\", 1: \"b\"}).join(\",\"));\nconsole.log(Array.from({length: 2}, (_, i) => i + 10).join(\",\"));\nconsole.log(Array.from(\"ab\").length);\n",
    ),
    (
        "d0-parseint-edges",
        "console.log(parseInt(\"42\"));\nconsole.log(parseInt(\"  42px\"));\nconsole.log(parseInt(\"0x1f\"));\nconsole.log(parseInt(\"1f\", 16));\nconsole.log(parseInt(\"10\", 2));\nconsole.log(parseInt(\"08\"));\nconsole.log(parseInt(\"z\", 36));\nconsole.log(parseInt(\"abc\"));\nconsole.log(parseFloat(\"3.14abc\"));\nconsole.log(parseFloat(\".5\"));\nconsole.log(parseFloat(\"1e3\"));\nconsole.log(parseFloat(\"0x10\"));\n",
    ),
    (
        "d0-number-coercion",
        "console.log(+true, +false, +\"\", +\"  12 \", +null, +undefined);\nconsole.log(Number(true), Number([]), Number([5]), Number([1,2]), Number({}));\nconst o = { valueOf() { return 41; } };\nconsole.log(o + 1, +o);\nconst p = { toString() { return \"7\"; } };\nconsole.log(p + 1, +p);\nconst q = { valueOf() { return 1; }, toString() { return \"2\"; } };\nconsole.log(q + 0, String(q));\nconsole.log(1 - \"2\", \"3\" * \"4\", \"10\" / 2);\n",
    ),
    (
        "d0-comma-void",
        "let x = 1;\nconst y = (x = 5, x + 1);\nconsole.log(y, x);\nconsole.log((1, 2, 3));\nconsole.log(void 0, typeof void 0);\nconsole.log(void \"x\");\nlet n = 0;\nconst z = (n++, n++, n);\nconsole.log(z, n);\n",
    ),
    (
        "d0-in-operator",
        "const o = {a: 1};\nconsole.log(\"a\" in o, \"b\" in o);\nconsole.log(\"toString\" in o);\nconsole.log(o.hasOwnProperty(\"a\"), o.hasOwnProperty(\"toString\"));\nconsole.log(o.propertyIsEnumerable(\"a\"), o.propertyIsEnumerable(\"toString\"));\nconst a = [10, 20];\nconsole.log(0 in a, 2 in a, \"length\" in a);\nconsole.log(\"p\" in Object.create({p: 1}));\n",
    ),
    (
        "d0-string-raw",
        "console.log(String.raw`a\\nb`);\nconsole.log(String.raw`x${1}y${2}z`);\nconsole.log(String.raw`\\u0041`);\nconsole.log(String.raw({ raw: [\"a\", \"b\"] }, 1));\nconsole.log(`a\\nb`);\n",
    ),
    (
        "d0-date-methods",
        "const d = new Date(Date.UTC(2021, 4, 6, 7, 8, 9));\nconsole.log(d.getTime());\nconsole.log(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate());\nconsole.log(d.getUTCHours(), d.getUTCMinutes(), d.getUTCSeconds());\nconsole.log(d.toISOString());\nconsole.log(Date.parse(\"2021-05-06T07:08:09.000Z\"));\nconsole.log(Date.UTC(1970, 0, 1));\nconst bad = new Date(NaN);\nconsole.log(bad.getTime(), Object.is(bad.getTime(), NaN));\nconsole.log(Date.parse(\"not a date\"));\n",
    ),
    (
        "d0-iterator-helpers",
        "console.log([1,2,3,4].values().map((x) => x * 2).toArray().join(\",\"));\nconsole.log([1,2,3,4].values().filter((x) => x % 2 === 0).toArray().join(\",\"));\nconsole.log([1,2,3,4].values().take(2).toArray().join(\",\"));\nconsole.log([1,2,3,4].values().drop(2).toArray().join(\",\"));\nconsole.log([1,2,3].values().reduce((a, b) => a + b));\nconsole.log([1,2,3].values().some((x) => x === 2));\nconsole.log([1,2,3].values().find((x) => x > 1));\nconsole.log([1,2,3].values().flatMap((x) => [x, x]).toArray().join(\",\"));\n",
    ),
    (
        "d0-object-descriptor-flags",
        "const o = {};\nObject.defineProperty(o, \"a\", { value: 1, enumerable: false, writable: false, configurable: false });\nconst d = Object.getOwnPropertyDescriptor(o, \"a\");\nconsole.log(d.value, d.writable, d.enumerable, d.configurable);\nconsole.log(o.a);\nconsole.log(Object.keys(o).length);\ntry { Object.defineProperty(o, \"a\", { value: 3 }); } catch (e) { console.log(e.name); }\nconst p = { get x() { return 7; } };\nconst pd = Object.getOwnPropertyDescriptor(p, \"x\");\nconsole.log(typeof pd.get, typeof pd.set, pd.enumerable, pd.configurable);\nconsole.log(JSON.stringify(Object.getOwnPropertyDescriptor([1], \"0\")));\n",
    ),
    (
        "d0-process-data-properties",
        "console.log(Array.isArray(process.argv), process.argv.length >= 1, typeof process.env, typeof process.version, typeof process.platform);\n",
    ),
    (
        "d0-buffer-statics-encodings-and-slice",
        "function p(l, v) { console.log(l + ':' + v); }\nconst b = Buffer.from('hello');\np('len', b.length);\np('idx', b[0] + ',' + b[4] + ',' + b[9]);\np('isbuf', Buffer.isBuffer(b) + ',' + Buffer.isBuffer([1]));\np('arr', Array.isArray(b));\np('enc', [Buffer.isEncoding('utf8'), Buffer.isEncoding('hex'), Buffer.isEncoding('base64'), Buffer.isEncoding('latin1'), Buffer.isEncoding('utf-8'), Buffer.isEncoding('nope')].join(','));\np('bl', Buffer.byteLength('h\\u00e9llo') + ',' + Buffer.byteLength('6162', 'hex') + ',' + Buffer.byteLength('aGVsbG8=', 'base64'));\np('hex', Buffer.from('68656c6c6f', 'hex').toString('utf8'));\np('b64', Buffer.from('hello').toString('base64'));\np('lat', Buffer.from([0x68, 0xe9]).toString('latin1'));\np('eq', Buffer.from('abc').equals(Buffer.from('abc')) + ',' + Buffer.from('abc').equals(Buffer.from('abd')));\nconst c = Buffer.concat([Buffer.from('ab'), Buffer.from('cd')]);\np('concat', c.toString());\nconst s = b.slice(1, 4);\ns[0] = 88;\np('slice', s.toString() + ',' + b.toString());\n",
    ),
    (
        "d0-array-constructor-forms",
        "console.log(new Array(3).length);\nconsole.log(new Array(3)[0]);\nconsole.log(Array(1, 2, 3).join(\"-\"));\nconsole.log(Array.of(3).length, Array.of(3)[0]);\nconsole.log(Array(3).fill(0).join(\",\"));\nconsole.log(new Array(\"3\").length, new Array(\"3\")[0]);\n",
    ),
    (
        "d0-mixed-accessor-data-literals",
        "const o = { get x() { return 1; }, x: 2 };\nconsole.log(o.x);\nconst p = { x: 2, get x() { return 1; } };\nconsole.log(p.x);\nconst q = { set x(v) { this._x = v; }, x: 5 };\nconsole.log(q.x);\nconst s = Symbol(\"s\");\nconst r = { get [s]() { return 1; }, [s]: 2 };\nconsole.log(r[s]);\nlet k = \"y\";\nconst t = { [k]: 3, get [k]() { return 4; } };\nconsole.log(t.y);\nconst u = { get [k]() { return 4; }, set [k](v) { this._k = v; }, [k]: 6 };\nconsole.log(u.y);\nconst g = { get a() { return 1; }, a: 7, get a() { return 8; } };\nconsole.log(g.a);\n",
    ),
    (
        "d0-proto-literal-and-object-prototype-proto",
        "const p = { a: 1 };\nconst o = { __proto__: p, b: 2 };\nconsole.log(o.a, o.b, Object.getPrototypeOf(o) === p, Object.keys(o).join(\",\"));\nconst n = { __proto__: null };\nconsole.log(Object.getPrototypeOf(n) === null, \"toString\" in n, n.toString === undefined, n.__proto__);\nconst pr = { __proto__: 5 };\nconsole.log(Object.getPrototypeOf(pr) === Object.prototype, pr.__proto__ === Object.prototype);\nconst d = Object.getOwnPropertyDescriptor(Object.prototype, \"__proto__\");\nconsole.log(typeof d.get, typeof d.set, d.enumerable, d.configurable);\nconst t = {};\nt.__proto__ = p;\nconsole.log(t.a, Object.getPrototypeOf(t) === p);\nt.__proto__ = null;\nconsole.log(Object.getPrototypeOf(t) === null, t.a);\ntry { const c = {}; c.__proto__ = c; } catch (e) { console.log(e.name); }\nconsole.log((5).__proto__ === Number.prototype, \"ab\".__proto__ === String.prototype);\nconst cp = { [\"__proto__\"]: p };\nconsole.log(Object.getPrototypeOf(cp) === p, Object.prototype.hasOwnProperty.call(cp, \"__proto__\"));\n",
    ),
    (
        "d0-instanceof-bound-and-prototype-chain",
        "function A() {}\nconst B = A.bind(null);\nconst a = new A();\nconsole.log(a instanceof A, a instanceof B, B.prototype);\nconsole.log(\"prototype\" in B, B.hasOwnProperty(\"prototype\"), Object.getOwnPropertyDescriptor(B, \"prototype\"));\nconsole.log(Object.getOwnPropertyNames(B).join(\",\"), B.name, B.length);\nconst b = new B();\nconsole.log(b instanceof A, b instanceof B);\nfunction C() {}\nObject.defineProperty(C, Symbol.hasInstance, { value: function(x) { return x === 42; } });\nconsole.log(42 instanceof C, 7 instanceof C);\nfunction D() {}\nfunction E() {}\nE.prototype = Object.create(D.prototype);\nconst e = new E();\nconsole.log(e instanceof D, e instanceof E);\nconsole.log([] instanceof Object, \"x\" instanceof Object, (() => {}) instanceof Function);\n",
    ),
    (
        "d0-accessor-get-set-edges",
        "const o = { x: 5, get y() { return this.x * 2; }, set y(v) { this.x = v; } };\nconsole.log(o.y);\no.y = 9;\nconsole.log(o.x);\nconst d = Object.getOwnPropertyDescriptor(o, \"y\");\nconsole.log(typeof d.get, typeof d.set, d.enumerable, d.configurable);\nconst p = { get x() { return this.v + 1; }, set x(v) { this.v = v * 2; } };\nconst c = Object.create(p);\nc.v = 10;\nconsole.log(c.x);\nc.x = 4;\nconsole.log(c.v);\nconst def = {};\nObject.defineProperty(def, \"a\", { get() { return 5; }, configurable: true });\nObject.defineProperty(def, \"a\", { set(v) { this.w = v; } });\nconsole.log(def.a);\ndef.a = 3;\nconsole.log(def.w);\nObject.defineProperty(def, \"a\", { value: 7, writable: true, configurable: true });\nconsole.log(def.a);\nconsole.log(delete def.a, def.a);\nlet log = [];\nObject.defineProperty(Object.prototype, \"zz\", { set(v) { log.push(v); }, configurable: true });\nconst lit = { zz: 2 };\nconsole.log(log.length, lit.zz);\ndelete Object.prototype.zz;\nconst src = { get g() { return 4; } };\nconsole.log(JSON.stringify(src));\nconst tgt = { set s(v) { this.got = v * 2; } };\nObject.assign(tgt, { s: 4 });\nconsole.log(tgt.got);\n",
    ),
    (
        "d0-symbol-keyed-accessors",
        "const s = Symbol(\"s\");\nconst o = { get [s]() { return 7; }, set [s](v) { this.v = v; } };\nconsole.log(o[s]);\no[s] = 9;\nconsole.log(o.v);\nconst d = Object.getOwnPropertyDescriptor(o, s);\nconsole.log(typeof d.get, typeof d.set);\nconst p = { get [s]() { return this.x; } };\nconst q = Object.create(p);\nq.x = 3;\nconsole.log(q[s]);\nconsole.log(s in o, delete o[s], s in o);\n",
    ),
    (
        // WeakMap/WeakSet: member ops, constructor iterables, undefined
        // size, no iteration surface, and invalid-key TypeErrors.
        // Node: 10 true false undefined / 30 / true false false / undefined [object WeakMap] /
        // set:TypeError / get:TypeError / true false / true true false / undefined [object WeakSet] /
        // add:TypeError / init:TypeError / winit:TypeError / undefined undefined
        "d0-weakmap-weakset",
        "const k1 = {};\nconst k2 = {a: 1};\nconst wm = new WeakMap([[k1, 10]]);\nconsole.log(wm.get(k1), wm.has(k1), wm.has(k2), wm.get(k2));\nwm.set(k2, 20);\nconsole.log(wm.get(k1) + wm.get(k2));\nconsole.log(wm.delete(k1), wm.has(k1), wm.delete(k1));\nconsole.log(wm.size, Object.prototype.toString.call(wm));\ntry { wm.set(1, 2); } catch (e) { console.log(\"set:\" + e.name); }\ntry { wm.get(\"x\"); } catch (e) { console.log(\"get:\" + e.name); }\nconst ws = new WeakSet([k1]);\nconsole.log(ws.has(k1), ws.has(k2));\nws.add(k2);\nconsole.log(ws.has(k2), ws.delete(k1), ws.has(k1));\nconsole.log(ws.size, Object.prototype.toString.call(ws));\ntry { ws.add(3); } catch (e) { console.log(\"add:\" + e.name); }\ntry { new WeakMap([[1, 2]]); } catch (e) { console.log(\"init:\" + e.name); }\ntry { new WeakSet([3]); } catch (e) { console.log(\"winit:\" + e.name); }\nconsole.log(typeof ws[Symbol.iterator], typeof wm.forEach);\n",
    ),
    (
        // String.prototype.concat/localeCompare ToString-coerce their
        // arguments (Symbols throw), accept optional locale args, and a
        // String wrapper forwards concat.
        "d0-string-concat-locale-coercion",
        "console.log(\"a\".concat(1, \"b\", null, undefined, true, [2], {}));\nconsole.log(\"\".concat(), \"x\".concat());\nconsole.log(\"a\".localeCompare(1), \"a\".localeCompare(undefined), \"a\".localeCompare(\"b\", \"en\"));\ntry { \"a\".concat(Symbol(\"s\")); } catch (e) { console.log(\"sym:\" + e.name); }\ntry { \"a\".localeCompare(Symbol(\"s\")); } catch (e) { console.log(\"lsym:\" + e.name); }\nconsole.log(\"a\".localeCompare(\"a\", \"en\", { sensitivity: \"base\" }));\nconsole.log(new String(\"ab\").concat(\"cd\"), typeof \"a\".concat(\"b\"));\nconsole.log(\"a\".localeCompare(), \"b\".localeCompare(\"a\"));\n",
    ),
    (
        // AsyncGeneratorYield awaits the yielded value (a promise yields
        // its fulfilment) and keeps yield order across requests.
        "d0-async-gen-yield-await",
        "async function* g() { yield Promise.resolve(5); yield await Promise.resolve(6); console.log(\"after\"); }\nasync function main() {\n  const it = g();\n  const a = await it.next(); console.log(a.value, typeof a.value);\n  const b = await it.next(); console.log(b.value, b.done);\n  const c = await it.next(); console.log(c.value, c.done);\n}\nmain();\n",
    ),
    (
        // Async yield* delegates to async and sync iterators, awaits
        // each step result, and propagates the delegate's return value.
        "d0-async-gen-yield-star",
        "async function* inner() { yield 1; return 2; }\nfunction* sync() { yield 3; return 4; }\nasync function* outer() { const a = yield* inner(); console.log(\"a=\" + a); yield a + 10; const b = yield* sync(); console.log(\"b=\" + b); yield b + 20; }\nasync function main() { for await (const v of outer()) console.log(v); }\nmain();\n",
    ),
    (
        // Async generator throw/finally, and closing an async generator
        // after a for-await break lets a later next() report done.
        "d0-async-gen-throw-finally-close",
        "async function* g() { try { yield 1; yield 2; } catch (e) { console.log(\"caught \" + e); yield 3; } finally { console.log(\"fin\"); } }\nasync function main() {\n  const it = g();\n  console.log((await it.next()).value);\n  console.log((await it.throw(\"boom\")).value);\n  console.log((await it.next()).value, (await it.next()).done);\n  async function* h() { yield \"a\"; yield \"b\"; }\n  const it2 = h();\n  for await (const v of it2) { console.log(\"got \" + v); break; }\n  const r = await it2.next();\n  console.log(\"closed\", r.done);\n}\nmain();\n",
    ),
    (
        // for-await over a string (the sync @@iterator protocol through
        // Function.prototype.call), awaited values, and a rejected value
        // unwinding through the loop's finally close.
        "d0-for-await-string-and-close",
        "async function main() {\n  let s = \"\";\n  for await (const ch of \"xyz\") s += ch + \"-\";\n  console.log(s);\n  for await (const n of [Promise.resolve(1), 2]) console.log(n);\n  try { for await (const v of [1, Promise.reject(new Error(\"rej\")), 3]) console.log(v); } catch (e) { console.log(\"caught:\" + e.message); }\n  const log = [];\n  const it = { i: 0, [Symbol.iterator]() { return this; }, next() { return { value: ++this.i, done: this.i > 5 }; }, return() { log.push(\"ret\"); return { done: true }; } };\n  for await (const v of it) { if (v === 2) break; log.push(v); }\n  console.log(log.join(\",\"));\n}\nmain();\n",
    ),
    (
        // Closures sharing one mutable cell, per-iteration mutable cells,
        // catch/for-of captures, and recursive nested-function capture.
        "d0-closure-shared-cells",
        "function make() {\n  let n = 0;\n  const inc = () => { n = n + 1; return n; };\n  const get = () => n;\n  const add = (d) => { n = n + d; return get(); };\n  return [inc, get, add];\n}\nconst fns = make();\nconsole.log(fns[0](), fns[1](), fns[2](10), fns[1]());\nfunction counters() {\n  const fs = [];\n  for (let i = 0; i < 3; i++) {\n    let c = 0;\n    fs.push(() => { c += 1; return i * 10 + c; });\n  }\n  return fs;\n}\nconst fs = counters();\nconsole.log(fs[0](), fs[0](), fs[1](), fs[2](), fs[2]());\nfunction cap() {\n  const out = [];\n  try { throw 7; } catch (e) { out.push(() => e); }\n  for (const v of [1, 2]) { out.push(() => v * 10); }\n  return out[0]() + out[1]() + out[2]();\n}\nconsole.log(cap());\nfunction rec() {\n  let calls = 0;\n  function f(n) { calls = calls + 1; return n < 2 ? 1 : n * f(n - 1); }\n  return f(5) + calls;\n}\nconsole.log(rec());\n",
    ),
    (
        "d0-array-es2024-copywithin-immutables",
        "function show(l, v) { console.log(l + \":\" + v); }\nshow(\"cw\", [1,2,3,4,5].copyWithin(1, 3, 4).join(\",\"));\nshow(\"cwneg\", [1,2,3,4,5].copyWithin(-2, -3, -1).join(\",\"));\nvar sp = [1,,3]; sp.copyWithin(1, 0);\nshow(\"cwhole\", sp.length + \"|\" + (1 in sp) + \"|\" + (2 in sp) + \"|\" + sp[1]);\nvar o = {0:'a',1:'b',2:'c',3:'d',length:4};\nvar r = Array.prototype.copyWithin.call(o, 1, 0);\nshow(\"cwlike\", o[0]+o[1]+o[2]+o[3] + \"|\" + (r === o));\nvar o2 = {0:'a',1:'b',2:'c',length:3};\nArray.prototype.copyWithin.call(o2, 0, 1);\nshow(\"cwlike2\", o2[0]+o2[1]+o2[2]);\ntry { Array.prototype.copyWithin.call(\"abcd\", 0, 1); } catch (e) { show(\"cwstr\", e.name); }\nshow(\"ts\", [3,1,2].toSorted(function(a,b){ return b - a; }).join(\",\"));\nvar s = [3,1,2]; var ts = s.toSorted();\nshow(\"tsimm\", s.join(\",\") + \"|\" + (ts === s));\nshow(\"tr\", [1,,3].toReversed().map(function(x){ return x === undefined ? \"u\" : x; }).join(\",\"));\nshow(\"tsp\", [1,2,3,4].toSpliced(1, 2, 9).join(\",\"));\nshow(\"w\", [1,2,3].with(-1, 9).join(\",\"));\ntry { [1,2].with(2, 0); } catch (e) { show(\"woob\", e.name); }\nshow(\"fl\", [1,2,3,2].findLast(function(x){ return x === 2; }) + \"|\" + [1,2,3,2].findLastIndex(function(x){ return x === 2; }));\n",
    ),
    (
        "d0-set-es2025-methods",
        "function show(l, v) { console.log(l + \":\" + v); }\nfunction arr(s) { return [...s].join(\",\"); }\nvar a = new Set([1,2,3]);\nshow(\"u\", arr(a.union(new Set([3,4]))));\nshow(\"i\", arr(a.intersection(new Set([2,3]))));\nshow(\"d\", arr(a.difference(new Set([2]))));\nshow(\"sd\", arr(a.symmetricDifference(new Set([3,4]))));\nshow(\"sub\", new Set([1,2]).isSubsetOf(new Set([1,2,3])));\nshow(\"sup\", new Set([1,2,3]).isSupersetOf(new Set([2])));\nshow(\"dis\", new Set([1,2]).isDisjointFrom(new Set([3])));\nshow(\"dis2\", new Set([1,2]).isDisjointFrom(new Set([2])));\nshow(\"nan\", arr(new Set([NaN]).union(new Set([NaN]))));\nshow(\"z\", arr(new Set([-0]).intersection(new Set([0]))));\nvar sl = { size: 2, has: function(v) { return v === 1 || v === 4; }, keys: function() { var xs = [1, 4]; var i = 0; return { next: function() { return i < xs.length ? { value: xs[i++], done: false } : { done: true }; } }; } };\nshow(\"sl\", arr(new Set([1,2]).union(sl)) + \"|\" + arr(new Set([1,2]).symmetricDifference(sl)) + \"|\" + new Set([1,2,4]).isSupersetOf(sl));\nshow(\"map\", arr(new Set([1]).union(new Map([[1,\"a\"],[2,\"b\"]]))));\nshow(\"proto\", typeof Set.prototype.union + \"|\" + arr(Set.prototype.union.call(new Set([1]), new Set([2]))));\ntry { new Set().union({}); } catch (e) { show(\"bad\", e.name); }\ntry { Set.prototype.union.call([1], new Set([1])); } catch (e) { show(\"recv\", e.name); }\n",
    ),
    (
        "d0-groupby-object-map",
        "function show(l, v) { console.log(l + \":\" + v); }\nvar o = Object.groupBy([1,2,3,4], function(x){ return x % 2 === 0 ? \"even\" : \"odd\"; });\nshow(\"keys\", Object.keys(o).join(\",\"));\nshow(\"even\", o.even.join(\",\"));\nshow(\"proto\", Object.getPrototypeOf(o) === null);\nvar idx = Object.groupBy([\"a\",\"b\"], function(x,i){ return \"k\" + i; });\nshow(\"idx\", Object.keys(idx).join(\",\") + \"|\" + idx.k1.join(\"\"));\nvar sym = Symbol(\"s\");\nvar gs = Object.groupBy([1,2], function(x){ return x === 1 ? sym : \"x\"; });\nshow(\"sym\", gs[sym].join(\",\") + \"|\" + Object.getOwnPropertySymbols(gs).length);\nshow(\"iter\", Object.groupBy(new Set([1,2,3]), function(x){ return x > 1 ? \"big\" : \"small\"; }).big.join(\",\"));\ntry { Object.groupBy([1], 5); } catch (e) { show(\"badcb\", e.name); }\nvar m = Map.groupBy([1,2,3,4], function(x){ return x % 2 === 0 ? \"even\" : \"odd\"; });\nshow(\"m\", [...m.keys()].join(\",\") + \"|\" + m.get(\"even\").join(\",\") + \"|\" + (m instanceof Map));\nvar mn = Map.groupBy([1,2], function(){ return NaN; });\nshow(\"mnan\", mn.size + \"|\" + mn.get(NaN).join(\",\"));\nvar mz = Map.groupBy([1], function(){ return -0; });\nshow(\"mzero\", Object.is([...mz.keys()][0], 0));\n",
    ),
    (
        "d0-string-raw-wellformed",
        "function show(l, v) { console.log(l + \":\" + v); }\nfunction t(l, f) { try { console.log(l + \":\" + f()); } catch (e) { console.log(l + \":\" + e.name); } }\nshow(\"r1\", String.raw`a\\nb`);\nshow(\"r2\", String.raw`x${1}y${2}z`);\nshow(\"r3\", String.raw({ raw: { length: 2, 0: \"x\", 1: \"y\" } }, \"!\"));\nshow(\"r4\", String.raw({ raw: \"ab\" }, \"-\"));\nshow(\"r5\", String.raw({ raw: 5 }));\nshow(\"r6\", String.raw({ raw: [\"a\",\"b\",\"c\",\"d\"] }, 1, undefined));\nshow(\"r7\", String.raw({ raw: [,\"b\"] }));\nt(\"rnull\", function(){ return String.raw({ raw: null }); });\nt(\"rnone\", function(){ return String.raw(); });\nt(\"iwf\", function(){ return \"ok\".isWellFormed(); });\nt(\"twf\", function(){ return \"ok\".toWellFormed(); });\nt(\"piwf\", function(){ return String.prototype.isWellFormed.call(123); });\nt(\"ptwf\", function(){ return String.prototype.toWellFormed.call(123); });\nt(\"pin\", function(){ return String.prototype.isWellFormed.call(null); });\nt(\"pis\", function(){ return String.prototype.isWellFormed.call(Symbol(\"x\")); });\nt(\"pobj\", function(){ return String.prototype.isWellFormed.call({toString: function(){ return \"hi\"; }}); });\nshow(\"read\", typeof \"\".isWellFormed + \"|\" + (String.prototype.isWellFormed === String.prototype.isWellFormed));\n",
    ),
    (
        "d0-number-is-edges",
        "function show(l, v) { console.log(l + \":\" + v); }\nshow(\"nan\", Number.isNaN(NaN) + \",\" + Number.isNaN(\"NaN\") + \",\" + Number.isNaN(undefined) + \",\" + Number.isNaN(0/0));\nshow(\"fin\", Number.isFinite(1) + \",\" + Number.isFinite(\"1\") + \",\" + Number.isFinite(Infinity) + \",\" + Number.isFinite(NaN));\nshow(\"int\", Number.isInteger(1.0) + \",\" + Number.isInteger(1.5) + \",\" + Number.isInteger(-0) + \",\" + Number.isInteger(\"1\") + \",\" + Number.isInteger(Infinity));\nshow(\"safe\", Number.isSafeInteger(9007199254740991) + \",\" + Number.isSafeInteger(9007199254740992) + \",\" + Number.isSafeInteger(-9007199254740991));\nshow(\"consts\", Number.MAX_SAFE_INTEGER + \"|\" + Number.MIN_SAFE_INTEGER + \"|\" + Number.EPSILON + \"|\" + Number.MIN_VALUE);\nshow(\"parse\", Number.parseInt(\"42\") + \",\" + Number.parseFloat(\"3.5\"));\n",
    ),
    (
        "d0-proxy-invariants-and-revoked",
        "try { Object.keys(new Proxy({}, { ownKeys() { return [\"a\", \"a\"]; } })); console.log(\"dup:no\"); } catch (e) { console.log(\"dup:\" + e.name); }\nconst t1 = { a: 1 };\nconst p1 = new Proxy(t1, { defineProperty() { return true; } });\nconsole.log(Reflect.defineProperty(p1, \"a\", { value: 2, enumerable: false }));\ntry { Reflect.defineProperty(p1, \"a\", { configurable: false }); console.log(\"noncfg:no\"); } catch (e) { console.log(\"noncfg:\" + e.name); }\nconst t2 = {};\nObject.defineProperty(t2, \"x\", { get() { return 1; }, configurable: false });\nconst p2 = new Proxy(t2, { getOwnPropertyDescriptor() { return { get() { return 2; }, configurable: false, enumerable: false }; } });\ntry { Object.getOwnPropertyDescriptor(p2, \"x\"); console.log(\"acc:no\"); } catch (e) { console.log(\"acc:\" + e.name); }\nconst p3 = new Proxy({ a: 1 }, { get: 42 });\ntry { p3.a; console.log(\"trap:no\"); } catch (e) { console.log(\"trap:\" + e.name); }\nconst p4 = new Proxy({ a: 1 }, { get: null });\nconsole.log(\"nulltrap:\" + p4.a);\nconst r = Proxy.revocable({}, {});\nr.revoke();\ntry { Object.prototype.toString.call(r.proxy); console.log(\"rev:no\"); } catch (e) { console.log(\"rev:\" + e.name); }\ntry { r.proxy instanceof Object; console.log(\"inst:no\"); } catch (e) { console.log(\"inst:\" + e.name); }\ntry { const o = {}; o[r.proxy] = 1; console.log(\"key:no\"); } catch (e) { console.log(\"key:\" + e.name); }\ntry { [...r.proxy]; console.log(\"spread:no\"); } catch (e) { console.log(\"spread:\" + e.name); }\nconst rp = Proxy.revocable({ x: 1 }, {});\nrp.revoke();\nconst child = Object.create(rp.proxy);\ntry { child.x; console.log(\"chain:no\"); } catch (e) { console.log(\"chain:\" + e.name); }\nconst live = new Proxy([1, 2], {});\nconsole.log([...live].join(\",\"));\nlet s = \"\";\nfor (const x of live) { s += x; }\nconsole.log(s);\nconsole.log(Array.from(live).join(\",\"));\n",
    ),
    (
        "d0-function-object-surface",
        "function f(a, b) { return a + b; }\nconst arrow = (a) => a + 1;\nconst obj = { m(a) { return a; } };\nconst asyncFn = async function af(a) { return a; };\nconst bound = f.bind(null, 1);\nconsole.log(typeof arrow.prototype, \"prototype\" in arrow);\nconsole.log(typeof obj.m.prototype, \"prototype\" in obj.m);\nconsole.log(typeof asyncFn.prototype);\nconsole.log(typeof bound.prototype, \"prototype\" in bound);\nconsole.log(typeof Math.max.prototype);\nconsole.log(typeof Function.prototype.prototype);\nconsole.log(Object.getOwnPropertyNames(bound).join(\",\"));\nconsole.log(Object.getOwnPropertyNames(f).join(\",\"));\nconsole.log(Object.getOwnPropertyDescriptor(bound, \"name\").value, Object.getOwnPropertyDescriptor(bound, \"length\").value);\nconsole.log(JSON.stringify(Object.getOwnPropertyDescriptor(arrow, \"prototype\")));\nconsole.log(Function.prototype.toString.call(new Proxy(f, {})));\nconsole.log(Function.prototype.bind.call(f, null, 3)(4));\nconsole.log(f.apply(null, null));\nconsole.log(f.apply(null, { length: 2, 0: 5, 1: 6 }));\nconsole.log(new Function(\"a\", \"return a * 2\").name);\nconsole.log(new Function(\"a\", \"return a * 2\")(21));\ntry { new obj.m(); console.log(\"newm:no\"); } catch (e) { console.log(\"newm:\" + e.name); }\ntry { new asyncFn(); console.log(\"newaf:no\"); } catch (e) { console.log(\"newaf:\" + e.name); }\ntry { Proxy({}, {}); console.log(\"proxycall:no\"); } catch (e) { console.log(\"proxycall:\" + e.name); }\ntry { Function.prototype.toString.call(new Proxy({}, {})); console.log(\"ts:no\"); } catch (e) { console.log(\"ts:\" + e.name); }\n",
    ),
    (
        "d0-json-hooks-boxed",
        r#"function t(l, f) { try { console.log(l + "=" + f()); } catch (e) { console.log(l + "=ERR:" + e.name); } }
BigInt.prototype.toJSON = function (k) { return "big:" + this + ":" + k; };
t("big-json", () => JSON.stringify(1n));
t("big-json-obj", () => JSON.stringify(Object(1n)));
t("big-in-obj", () => JSON.stringify({x: 1n}));
delete BigInt.prototype.toJSON;
t("big", () => JSON.stringify(1n));
t("big-obj", () => JSON.stringify(Object(1n)));
t("boxnum", () => JSON.stringify(new Number(3)));
t("boxnum-props", () => { const n = new Number(3); n.x = 1; return JSON.stringify(n); });
t("boxstr", () => JSON.stringify(new String("ab")));
t("boxstr-empty", () => JSON.stringify(new String("")));
t("boxstr-emoji", () => JSON.stringify(new String("💥")));
t("boxstr-props", () => { const s = new String("ab"); s.x = 1; return JSON.stringify(s); });
t("boxbool", () => JSON.stringify(new Boolean(false)));
t("boxnan", () => JSON.stringify(new Number(NaN)));
t("boxarr", () => JSON.stringify([new Number(1), new String("x"), new Boolean(true)]));
t("getter-tojson", () => { const o = { get toJSON() { return function (k) { return "G:" + k; }; } }; return JSON.stringify(o); });
t("arr-tojson-proto", () => { Array.prototype.toJSON = function (k) { return "A:" + k; }; try { return JSON.stringify([1, 2]); } finally { delete Array.prototype.toJSON; } });
t("obj-tojson-proto", () => { Object.prototype.toJSON = function (k) { return "P:" + k; }; try { return JSON.stringify({a: 1}) + "|" + JSON.stringify([1]) + "|" + JSON.stringify(function () {}) + "|" + JSON.stringify(new Number(5)); } finally { delete Object.prototype.toJSON; } });
"#,
    ),
    (
        "d0-json-space-objects",
        r#"const o = {a: 1};
console.log(JSON.stringify(o, null, {0: "x", length: 1}));
console.log(JSON.stringify(o, null, {__anagama_number: 2}));
console.log(JSON.stringify(o, null, new Number(1.9)).split("\n").join("|"));
const n = new Number(2); n.extra = 1;
console.log(JSON.stringify(o, null, n).split("\n").join("|"));
const sw = new String("ab"); sw.extra = 1;
console.log(JSON.stringify(o, null, sw).split("\n").join("|"));
console.log(JSON.stringify(o, null, new Boolean(true)));
console.log(JSON.stringify(o, null, Infinity).split("\n").length);
console.log(JSON.stringify(o, null, -3));
console.log(JSON.stringify(o, null, "abcdefghijklmn").split("\n")[1]);
console.log(JSON.stringify(o, null, 2.5).split("\n").join("|"));
"#,
    ),
    (
        "d0-json-parse-strict",
        r#"function t(l, f) { try { console.log(l + "=" + f()); } catch (e) { console.log(l + "=ERR:" + e.name); } }
t("ctrl-nl", () => JSON.parse('"a\nb"'));
t("ctrl-tab", () => JSON.parse('"a\tb"'));
t("ctrl-nul", () => JSON.parse('"a\u0000b"'));
t("plus", () => JSON.parse("+1"));
t("lead0", () => JSON.parse("01"));
t("dot", () => JSON.parse("1."));
t("leaddot", () => JSON.parse(".5"));
t("exp", () => JSON.parse("1e"));
t("expplus", () => JSON.parse("1e+"));
t("minus", () => JSON.parse("-"));
t("dotdot", () => JSON.parse("1.2.3"));
t("trailarr", () => JSON.parse("[1,]"));
t("trailobj", () => JSON.parse('{"a":1,}'));
t("bom", () => JSON.parse("\uFEFF{}"));
t("trail", () => JSON.parse("1 2"));
t("badu", () => JSON.parse('"\\u12"'));
t("badesc", () => JSON.parse('"\\x"'));
t("ok-exp", () => JSON.parse("1e+2"));
t("ok-neg0", () => Object.is(JSON.parse("-0"), -0));
t("ok-inf", () => JSON.parse("1e400"));
t("ok-esc", () => JSON.stringify(JSON.parse('"\\"\\\\\\/\\b\\f\\n\\r\\t"')));
t("ok-surr", () => JSON.stringify(JSON.parse('"\\u0041\\u00e9\\ud83d\\udca5"')));
t("ok-coerce", () => JSON.parse(123));
t("ok-coerce2", () => JSON.parse({toString() { return "[1,2]"; }})[1]);
"#,
    ),
    (
        "d0-json-getters-array-replacer",
        r#"function t(l, f) { try { console.log(l + "=" + f()); } catch (e) { console.log(l + "=ERR:" + e.name); } }
const a = [1];
Object.defineProperty(a, "0", { get: function () { return this.length + 41; }, enumerable: true, configurable: true });
t("arr-getter", () => JSON.stringify(a));
const a2 = [1, 2];
Object.defineProperty(a2, "1", { get: function () { return 9; }, enumerable: true, configurable: true });
t("arr-getter2", () => JSON.stringify(a2));
const r = ["a"];
Object.defineProperty(r, "0", { get: function () { return this.length === 1 ? "b" : "x"; }, enumerable: true, configurable: true });
t("replacer-getter", () => JSON.stringify({a: 1, b: 2}, r));
const o = {};
Object.defineProperty(o, "x", { get: function () { return 7; }, enumerable: true, configurable: true });
t("obj-getter", () => JSON.stringify(o));
const live = { get a() { this.b = 9; return 1; }, b: 2 };
t("getter-mutate", () => JSON.stringify(live));
const drop = { get a() { delete this.b; return 1; }, b: 2 };
t("getter-delete", () => JSON.stringify(drop));
const bad = {};
Object.defineProperty(bad, "x", { get: function () { throw new RangeError("g"); }, enumerable: true, configurable: true });
t("getter-throws", () => JSON.stringify(bad));
"#,
    ),
    (
        "d0-json-reviver-order-delete",
        r#"const log = [];
const r = JSON.parse('{"10":1,"2":2,"a":{"b":3},"1":4}', function (k, v) { log.push(k + ":" + Array.isArray(this)); if (k === "b") { return undefined; } return v; });
console.log(log.join(","));
console.log(JSON.stringify(r));
const arr = JSON.parse("[1,2,3]", function (k, v) { if (k === "1") { return undefined; } return v; });
console.log(arr.length + "|" + (1 in arr) + "|" + JSON.stringify(arr));
let rootSame = "";
JSON.parse('{"a":1}', function (k, v) { if (k === "") { rootSame = String(this[""] === v) + ":" + (this.a === 1); } return k === "a" ? undefined : v; });
console.log(rootSame);
const nested = [];
JSON.parse("[[1],{\"a\":2}]", function (k, v) { nested.push(k); return v; });
console.log(nested.join(","));
"#,
    ),
    (
        "d0-json-cycle-errors",
        r#"function t(l, f) { try { console.log(l + "=" + f()); } catch (e) { console.log(l + "=ERR:" + e.name + ":" + e.message.split("\n")[0]); } }
const o = {a: 1}; o.self = o;
t("obj", () => JSON.stringify(o));
const a = []; a.push(a);
t("arr", () => JSON.stringify(a));
t("break-tojson", () => { const x = {a: 1}; x.self = x; x.toJSON = function () { return {ok: 1}; }; return JSON.stringify(x); });
t("break-repl", () => { const x = {a: 1}; x.self = x; return JSON.stringify(x, function (k, v) { return k === "self" ? 0 : v; }); });
t("shared", () => { const x = {a: 1}; return JSON.stringify([x, x]); });
"#,
    ),
    (
        "d0-json-omission-escapes",
        r#"const s = Symbol("s");
const o = {a: 1, u: undefined, f: function () {}, y: s, n: null};
Object.defineProperty(o, "hidden", { value: 2, enumerable: false });
o[s] = 3;
console.log(JSON.stringify(o));
console.log(JSON.stringify([undefined, function () {}, s, null]));
console.log(JSON.stringify(s));
const p = {inherited: 1};
const child = Object.create(p);
child.own = 2;
console.log(JSON.stringify(child));
console.log(JSON.stringify({a: 1}, function (k, v) { return k === "a" ? undefined : v; }));
console.log(JSON.stringify("a\"b\\c/\b\f\n\r\t\u0000\u001f\u007f\u2028"));
"#,
    ),
    (
        "d0-hoisted-fn-decl-vs-const-tdz",
        "console.log(typeof f);\nconsole.log(f());\ntry { console.log(v); } catch (e) { console.log(e.name); }\ntry { console.log(g); } catch (e) { console.log(e.name); }\nfunction f() { return 1; }\nconst v = 2;\nlet g = 3;\n",
    ),
    (
        // Lone surrogate halves survive literals, JSON parse/stringify,
        // and the core string methods (Node-verified line-for-line).
        "d0-lone-surrogate-string-surface",
        r#"const s = "\ud83d\ude00x\ud800";
console.log(s.length);
console.log(s.charCodeAt(0), s.charCodeAt(1), s.charCodeAt(3));
console.log(s.codePointAt(0), s.codePointAt(3));
console.log(s.slice(0, 1).charCodeAt(0), s.slice(1).charCodeAt(0));
console.log(s.at(3).charCodeAt(0), s.at(-1).charCodeAt(0));
console.log(s[3] === "\ud800", s.includes("\ud800"), s.indexOf("\ud800"));
console.log(s.concat("\ude00").length, s.concat("\ude00").charCodeAt(3), s.concat("\ude00").charCodeAt(4));
console.log(String.fromCharCode(0xD83D, 0xDE00).length);
console.log(String.fromCharCode(0xD800).charCodeAt(0));
console.log(String.fromCodePoint(0xD800).length, String.fromCodePoint(0xD800).charCodeAt(0));
console.log(String.fromCodePoint(0x1F600).length);
console.log("a\ud800b".split("\ud800").length);
console.log(JSON.stringify("a\ud800b".replace("\ud800", "-")));
const p = JSON.parse('"\\ud83d\\ude00\\ud800"');
console.log(p.length, p.charCodeAt(0), p.charCodeAt(2), p.charCodeAt(3));
console.log(JSON.stringify(p));
console.log(JSON.stringify("a\ud800b"));
console.log(JSON.stringify("\ud83d\ude00"));
console.log(JSON.parse('"\\ud800"').charCodeAt(0));
console.log(JSON.stringify("\ud83d") + JSON.stringify("\ude00"));
console.log("x".padStart(4, "\ud83d").length);
console.log("\ud800".isWellFormed(), "ab".isWellFormed());
console.log(JSON.stringify("\ud800".toWellFormed()));
"#,
    ),
    (
        "d0-proxy-array-iterator-lazy",
        r#"const log = [];
const arr = [10, 20, 30];
const p = new Proxy(arr, { get(t, k, r) { log.push(String(k)); return Reflect.get(t, k, r); } });
const out = [];
for (const v of p) { out.push(v); }
console.log(out.join(","));
console.log(log.join(","));
log.length = 0;
const it = Array.prototype.values.call(p);
console.log(JSON.stringify(it.next()), JSON.stringify(it.next()));
console.log(log.join(","));
arr.push(40);
console.log(JSON.stringify(it.next()));
console.log(log.join(","));
"#,
    ),
    (
        "d0-new-function-scope",
        r#"var y = 1;
const f = new Function("return y");
try { console.log(f()); } catch (e) { console.log(e.name + ":" + (e instanceof ReferenceError)); }
console.log(new Function("return typeof y")());
console.log(new Function("return typeof setTimeout")());
console.log(new Function("a", "b", "return a + b")(2, 3));
function g() { var y = 9; return new Function("return y"); }
try { console.log(g()()); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-bound-named-fn-expr",
        r#"const f = function named() { return 1; };
console.log(f.name);
const b = f.bind(null);
const d = Object.getOwnPropertyDescriptor(b, "name");
console.log(b.name, d.value, d.writable, d.enumerable, d.configurable);
const bb = b.bind(null);
console.log(bb.name);
"#,
    ),
    (
        "d0-builtin-length-arity",
        r#"console.log(Function.length, Function.prototype.length, Object.length, Array.length, String.length, Number.length, Boolean.length, Symbol.length, BigInt.length, RegExp.length);
console.log(JSON.stringify.length, JSON.parse.length, console.log.length);
console.log(Math.max.length, Math.min.length, Math.pow.length, parseInt.length, parseFloat.length);
console.log(Function.prototype.call.length, Function.prototype.apply.length, Function.prototype.bind.length, Function.prototype.toString.length);
console.log(Array.prototype.map.length, Array.prototype.reduce.length, Array.prototype.slice.length, Array.prototype.values.length, Array.isArray.length);
console.log(String.prototype.slice.length, String.prototype.includes.length, String.prototype.trim.length);
console.log(Object.keys.length, Object.assign.length, Object.defineProperty.length, Object.getOwnPropertyDescriptor.length, Object.prototype.hasOwnProperty.length);
console.log(Reflect.get.length, Reflect.set.length, Promise.length, Promise.prototype.then.length);
"#,
    ),
    (
        "d0-json-console-prototype-reads",
        r#"console.log(JSON.stringify.prototype, JSON.parse.prototype, console.log.prototype);
console.log(typeof JSON.stringify, typeof JSON.parse, typeof console.log);
console.log(JSON.stringify.name, JSON.parse.name, console.log.name);
const f = JSON.stringify;
console.log(f({a:1}));
const g = JSON.parse;
console.log(g('{"b":2}').b);
const log = console.log;
log("via-ref", JSON.stringify.length);
"#,
    ),
    (
        "d0-object-symbol-boxing",
        r#"const s = Symbol("box");
console.log(JSON.stringify(s));
console.log(JSON.stringify(Object(s)));
console.log(JSON.stringify({ s: s, b: Object(s) }));
const b = Object(s);
console.log(typeof b, b instanceof Symbol, b.valueOf() === s, b.description);
console.log(Object.prototype.toString.call(b), Object.prototype.toString.call(s));
console.log(Object.keys(b).length);
console.log(b.toString());
try { console.log(String(b)); } catch (e) { console.log(e.name + ":" + e.message); }
console.log(String(s));
console.log(Object.getPrototypeOf(b) === Symbol.prototype);
"#,
    ),
    (
        "d0-eval-unresolved-reference-error",
        r#"console.log(eval("1+2"));
let x = 10;
console.log(eval("x+5"));
try { eval("missingEvalName"); } catch (e) { console.log(e.name + ":" + (e instanceof ReferenceError)); }
console.log(eval("typeof missingEvalTypeof"));
console.log(eval("typeof x"));
"#,
    ),
    (
        "d0-globalthis-unqualified-bridge",
        r#"globalThis.foo = 41;
console.log(foo + 1);
console.log(new Function("return foo + 1")());
foo = 43;
console.log(globalThis.foo);
const setBar = new Function("bar = 7; return bar");
console.log(setBar(), globalThis.bar);
console.log(new Function("return typeof missingGlobalName")());
console.log(new Function("return globalThis.Math.max(2, 5)")());
console.log(globalThis.Object === Object, globalThis.Array === Array, typeof globalThis.JSON);
try { new Function("return missingFnGlobal")(); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-inferred-function-names",
        r#"const a = function() {};
const b = () => {};
let c; c = function() {};
let d; d = () => {};
const o = { e: function(){}, f: () => {}, g() {} };
o.h = function() {};
o["i j"] = () => {};
const arr = [function(){}, () => {}];
console.log(a.name, b.name, c.name, d.name);
console.log(o.e.name, o.f.name, o.g.name, o.h.name, o["i j"].name);
console.log(JSON.stringify(arr.map(function(f) { return f.name; })));
console.log(a.name === "a", b.name === "b");
"#,
    ),
    (
        "d0-builtin-first-class-sentinels",
        r#"console.log(typeof Object.is, typeof Array.prototype.push, typeof Array.prototype.concat, typeof Array.prototype.join, typeof Array.prototype.pop, typeof Array.prototype.flat);
console.log(typeof Object.entries, typeof Object.fromEntries, typeof Array.prototype.map, typeof Array.prototype.slice);
console.log(Object.is === Object.is, Array.prototype.push === [].push, Array.prototype.concat === [].concat, Array.prototype.join === [].join);
console.log(Object.is.name, Array.prototype.push.name, Array.prototype.concat.name);
console.log(Object.is.length, Array.prototype.push.length, Array.prototype.concat.length, Array.prototype.join.length);
const is = Object.is;
console.log(is(NaN, NaN), is(0, -0), is(1, 1));
const push = Array.prototype.push;
const target = [1];
console.log(push.call(target, 2, 3), JSON.stringify(target));
const concat = Array.prototype.concat;
console.log(JSON.stringify(concat.call([1], [2], 3)));
console.log(JSON.stringify([1, 2, 3, 4].flat()));
"#,
    ),
    (
        // Real private-use characters and lone surrogate halves coexist:
        // the internal escape no longer collides with U+E000..U+E7FF.
        "d0-real-pua-and-lone-surrogates",
        r#"const p = "\uE000\uE001\uE7FF";
console.log(p.length, p.charCodeAt(0), p.charCodeAt(1), p.charCodeAt(2), p.codePointAt(2));
console.log(p.slice(1, 3).length, p.slice(1, 3).charCodeAt(0), p.slice(1, 3).charCodeAt(1));
console.log(JSON.stringify(p) === '"' + p + '"');
const jp = JSON.parse(JSON.stringify(p));
console.log(jp.charCodeAt(0), jp.charCodeAt(2));
console.log(JSON.stringify("\uE000").length, JSON.stringify("\uD800").length);
const tricky = "\uE000\uE800\uEFFF\uE000";
console.log(tricky.length, tricky.charCodeAt(0), tricky.charCodeAt(1), tricky.charCodeAt(2), tricky.charCodeAt(3));
const mixed = "A\uE000\uD83D\uDE00\uD800\uE7FF";
console.log(mixed.length, mixed.charCodeAt(1), mixed.charCodeAt(4), mixed.charCodeAt(5));
console.log(mixed.codePointAt(2), mixed.codePointAt(3), mixed.codePointAt(4));
const cps = [...mixed];
console.log(cps.length, cps.map(c => c.charCodeAt(0)).join(","));
console.log(cps[2].charCodeAt(0), cps[2].charCodeAt(1));
let itChars = 0;
let last = -1;
for (const ch of mixed) { itChars++; last = ch.charCodeAt(0); }
console.log(itChars, last);
console.log(Array.from(mixed).length, Array.from(mixed)[3].length);
console.log(String.fromCharCode(0xE000).length, String.fromCharCode(0xE000).charCodeAt(0));
console.log(String.fromCodePoint(0xE000).charCodeAt(0), String.fromCodePoint(0xE7FF).charCodeAt(0));
console.log(String.fromCodePoint(0xD800).charCodeAt(0), String.fromCodePoint(0x1F600).length);
const re = /[\uE000-\uE7FF]+/;
const m = re.exec("\uE000\uE001x\uE7FF");
console.log(m[0].length, m.index, m[0].charCodeAt(0), m[0].charCodeAt(1));
console.log(/[\uD800-\uDFFF]/.test(mixed), /[\uD800-\uDFFF]/.test(p));
console.log(new RegExp("\uE000").test(p), new RegExp("\uD800").test(mixed), new RegExp("\uD800").test(p));
console.log(mixed.match(/./g).length);
const lj = JSON.parse('"a\\ud800b"');
console.log(lj.length, lj.charCodeAt(1), lj.charCodeAt(2));
console.log(JSON.stringify(lj) === '"a\\ud800b"');
const eb = new TextEncoder().encode("\uE000\uD800");
console.log(eb.length, eb[0], eb[1], eb[2], eb[3], eb[4], eb[5]);
console.log(new TextDecoder().decode(new Uint8Array([0xEE, 0x80, 0x80])).charCodeAt(0));
console.log(Buffer.from("\uE000", "utf8").toString("hex"));
console.log(Buffer.from("\uD800", "utf8").toString("hex"));
console.log(Buffer.from("\uE000", "utf16le").toString("hex"));
console.log(Buffer.from("\uD800", "utf16le").toString("hex"));
console.log(Buffer.from([0xee, 0x80, 0x80]).toString("utf8").charCodeAt(0));
console.log(Buffer.from([0x00, 0xd8]).toString("utf16le").charCodeAt(0));
"#,
    ),
    (
        "d0-typed-array-surface",
        r#"const names = ["Int8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array", "Uint32Array", "Float32Array", "Float64Array"];
console.log(names.map((n) => typeof globalThis[n]).join(","));
console.log(Int8Array.BYTES_PER_ELEMENT, Uint16Array.BYTES_PER_ELEMENT, Int32Array.BYTES_PER_ELEMENT, Float32Array.BYTES_PER_ELEMENT, Float64Array.BYTES_PER_ELEMENT, Uint8ClampedArray.BYTES_PER_ELEMENT);
const i8 = new Int8Array([-1, 127, 128, 256, -129, 3.9]);
console.log(i8.length, i8.byteLength, i8.BYTES_PER_ELEMENT, i8.join(","), i8 instanceof Int8Array, Object.prototype.toString.call(i8), Array.isArray(i8));
i8[0] = 300; i8[1] = -200; console.log(i8[0], i8[1]);
const u16 = new Uint16Array([1, 65536, -1, 3.7]);
console.log(u16.length, u16.byteLength, u16.join(","), u16[1], u16[2]);
const i32 = new Int32Array([2147483647, 2147483648, -2147483649, 1.5]);
console.log(i32.join(","), i32.byteLength);
const f32 = new Float32Array([1.1, -0, 3.14159265358979, NaN, Infinity]);
console.log(f32[0], f32[1], f32[2], Number.isNaN(f32[3]), f32[4]);
const f64 = new Float64Array([1.1, 3.14159265358979, 1e300]);
console.log(f64[0], f64[1], f64[2]);
const c = new Uint8ClampedArray([-1, 0.5, 1.5, 2.5, 3.5, 255.6, 300, NaN]);
console.log(c.join(","));
const from = Uint16Array.from([1, 2, 65537], (x) => x + 1);
console.log(from.join(","), from instanceof Uint16Array);
const of = Int16Array.of(1, -2, 40000);
console.log(of.join(","));
const s = new Int32Array([5, 6, 7, 8]);
console.log(s.subarray(1, 3).join(","), s.slice(1, 3).join(","), s.at(-1), s.indexOf(7), s.lastIndexOf(6), s.includes(8), s.includes(9));
s.set([9, 10], 1); console.log(s.join(","));
s.fill(4, 2); console.log(s.join(","));
const m = new Int16Array([1, 2, 3]);
console.log(m.map((x) => x * 2).join(","), m.filter((x) => x > 1).join(","), m.reduce((a, b) => a + b), m.reduceRight((a, b) => a - b));
console.log(m.find((x) => x > 1), m.findIndex((x) => x > 1), m.some((x) => x === 3), m.every((x) => x > 0));
let sum = 0; m.forEach((x) => { sum += x; }); console.log(sum);
const ab = new ArrayBuffer(8);
const view = new Uint16Array(ab, 2, 2);
console.log(view.length, view.byteLength, view.byteOffset, view.buffer === ab, view.join(","));
console.log(new Uint8Array(new Int8Array([-1, 2])).join(","));
console.log([...new Uint16Array([4, 5])].join(","));
console.log(new Uint16Array(3).join(","));
console.log(String(new Int8Array([1, 2])), JSON.stringify(new Int8Array([1, 2])));
console.log(Object.getPrototypeOf(Int8Array.prototype) === Object.getPrototypeOf(Uint16Array.prototype));
try { new Int8Array(-1); } catch (e) { console.log(e.name); }
try { Int8Array([1]); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-escape-unescape-globals",
        r#"console.log(escape("abc 123 é"), escape("a+b=c&d"), escape("😀"));
console.log(unescape("a%20b%u00e9%2B%uD83D%uDE00"), unescape("%zz%2"), unescape("%41%42"));
console.log(escape.length, unescape.length);
console.log(JSON.stringify(escape("")), JSON.stringify(unescape("")));
"#,
    ),
    (
        "d0-globalthis-builtins-audit",
        r#"const names = ["escape","unescape","Map","Set","Symbol","WeakMap","WeakSet","Promise","Object","Array","JSON","Math","Date","RegExp","Error","TypeError","RangeError","SyntaxError","ReferenceError","URIError","AggregateError","Number","String","Boolean","BigInt","Reflect","Proxy","parseInt","parseFloat","isNaN","isFinite","encodeURI","decodeURI","encodeURIComponent","decodeURIComponent","eval","Function","Uint8Array","Int8Array","Uint8ClampedArray","Int16Array","Uint16Array","Int32Array","Uint32Array","Float32Array","Float64Array","Buffer","process","console","globalThis","global","queueMicrotask","structuredClone","setTimeout","clearTimeout","crypto","atob","btoa","TextEncoder","TextDecoder","URL","URLSearchParams","AbortController","AbortSignal","EventTarget","Event","Iterator","WeakRef","FinalizationRegistry"];
console.log(names.map((n) => n + ":" + typeof globalThis[n]).join(" "));
console.log(globalThis.Map === Map, globalThis.Set === Set, globalThis.Symbol === Symbol, globalThis.Error === Error, globalThis.Int8Array === Int8Array, globalThis.escape === escape, globalThis.parseInt === parseInt, globalThis.parseFloat === parseFloat, globalThis.Reflect === Reflect, globalThis.BigInt === BigInt);
console.log(typeof globalThis.Reflect, globalThis.Reflect.get({ a: 1 }, "a"));
console.log(globalThis.Error === Error, new globalThis.TypeError("x") instanceof TypeError);
"#,
    ),
    (
        "d0-object-getownpropertydescriptors",
        r#"const o = { a: 1, get b() { return 2; } };
const s = Symbol("s");
o[s] = 3;
Object.defineProperty(o, "hidden", { value: 4, enumerable: false });
const d = Object.getOwnPropertyDescriptors(o);
console.log(Object.keys(d).join(","));
console.log(d.a.value, d.a.writable, d.a.enumerable, d.a.configurable);
console.log(typeof d.b.get, d.b.enumerable);
console.log(d.hidden.value, d.hidden.enumerable);
console.log(Object.getOwnPropertySymbols(d).length, d[s].value);
const arr = Object.getOwnPropertyDescriptors([10, 20]);
console.log(Object.keys(arr).join(","), arr.length.value, arr.length.enumerable);
"#,
    ),
    (
        "d0-array-prototype-aliases",
        r#"console.log(Array.prototype[Symbol.iterator] === Array.prototype.values);
console.log([].values === Array.prototype.values, [].map === Array.prototype.map, [].toReversed === Array.prototype.toReversed);
const from = Array.from; console.log(typeof from, from("abc").join(","), Array.from === Array.from);
const m = [1, 2, 3].map((x) => x * 2); console.log(m.join(","));
console.log(typeof Array.prototype.keys, typeof Array.prototype.entries, typeof Array.prototype.at, typeof Array.prototype.with);
"#,
    ),
    (
        "d0-builtin-named-fn-closures-and-set-undefined",
        r#"function Number(x) { return function(y) { return x + y; }; }
var add = Number(1);
console.log(add(2));
var s = new Set([, -0]);
var out = [];
s.forEach(function(v) { out.push(v); });
console.log(out.length, String(out[0]), Object.is(out[1], 0));
"#,
    ),
    // Typed-array completion (BigInt64Array/BigUint64Array, shared
    // buffers) and DataView, compared line-for-line against Node v26.
    // toSpliced on typed arrays is implemented but not pinned here:
    // Node v26 does not expose TypedArray.prototype.toSpliced, so it
    // has no oracle; a lower-dyn unit test covers it instead.
    (
        "d0-bigint-typed-arrays",
        r#"const names = ["BigInt64Array", "BigUint64Array"];
console.log(names.map((n) => typeof globalThis[n]).join(","));
console.log(BigInt64Array.BYTES_PER_ELEMENT, BigUint64Array.BYTES_PER_ELEMENT);
const a = new BigInt64Array([1n, -2n, 2n ** 63n - 1n, 2n ** 64n]);
console.log(a.length, a.byteLength, a.join(","), a[0], typeof a[0], a instanceof BigInt64Array, a instanceof BigUint64Array);
console.log(Object.prototype.toString.call(a), Array.isArray(a), a.constructor === BigInt64Array, a.BYTES_PER_ELEMENT);
const b = new BigUint64Array([-1n, 2n ** 64n + 5n, 18446744073709551615n]);
console.log(b.join(","), b[0], b[1], b instanceof BigUint64Array);
const c = new BigInt64Array(3);
console.log(c.join(","), c.length);
c[0] = 9n; c[1] = -5n;
console.log(c[0], c[1], c[2]);
try { c[0] = 1; } catch (e) { console.log(e.name); }
try { new BigInt64Array([1]); } catch (e) { console.log(e.name); }
console.log(new BigInt64Array(["5", "-7", true, false]).join(","));
console.log(BigInt64Array.from([1n, 2n]).join(","), BigUint64Array.of(1n, 2n).join(","));
console.log(BigInt64Array.from([1, 2], (x) => BigInt(x)).join(","));
console.log(c.map((x) => x * 2n).join(","), c.filter((x) => x < 0n).join(","), c.reduce((x, y) => x + y, 0n));
console.log(c.indexOf(-5n), c.includes(9n), c.find((x) => x < 0n), c.at(-1), c.at(5));
c.set([7n], 1); console.log(c.join(","));
c.fill(3n, 0, 1); console.log(c.join(","));
const sub = c.subarray(1, 3); console.log(sub.join(","), sub.length, sub.byteOffset, sub.buffer === c.buffer);
console.log(c.slice(1).join(","));
try { BigInt64Array([1n]); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-dataview-surface",
        r#"const ab = new ArrayBuffer(40);
const dv = new DataView(ab);
console.log(dv.byteLength, dv.byteOffset, dv.buffer === ab, Object.prototype.toString.call(dv), dv instanceof DataView);
dv.setInt8(0, -1); dv.setUint8(1, 255);
dv.setInt16(2, -1234, true); dv.setUint16(4, 65535, false);
dv.setInt32(6, -123456789, true); dv.setUint32(10, 4000000000, false);
dv.setFloat32(14, 1.5, true); dv.setFloat64(18, 3.141592653589793, false);
dv.setBigInt64(26, -1234567890123456789n, true);
console.log(dv.getInt8(0), dv.getUint8(1), dv.getInt16(2, true), dv.getUint16(4, false));
console.log(dv.getInt32(6, true), dv.getUint32(10, false), dv.getFloat32(14, true), dv.getFloat64(18, false));
console.log(dv.getBigInt64(26, true), dv.getBigUint64(26, true));
console.log(new Uint8Array(ab, 0, 2).join(","));
try { dv.getInt32(38); } catch (e) { console.log(e.name); }
try { new DataView(ab, 41); } catch (e) { console.log(e.name); }
try { new DataView({}); } catch (e) { console.log(e.name); }
const dv2 = new DataView(ab, 4, 24);
console.log(dv2.byteOffset, dv2.byteLength, dv2.buffer === ab);
dv2.setBigInt64(0, -1234567890123456789n, true); dv2.setBigUint64(8, 2n ** 64n - 1n, true);
console.log(dv2.getBigInt64(0, true), dv2.getBigUint64(8, true));
const x = new DataView(ab); x.setInt16(0, 0x8000, false); console.log(x.getInt16(0, false), x.getInt16(0, true));
console.log(new DataView(new ArrayBuffer(8)).getInt16(0));
const i32 = new Int32Array(ab);
i32[0] = 0x12345678;
console.log(x.getUint32(0, false).toString(16), x.getUint32(0, true).toString(16));
x.setInt32(0, -1, true);
console.log(i32[0]);
try { DataView(ab); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-typed-array-shared-buffer",
        r#"const ab = new ArrayBuffer(16);
const i32 = new Int32Array(ab);
const u8 = new Uint8Array(ab);
const dv = new DataView(ab);
i32[0] = 0x11223344;
console.log(u8.join(","), dv.getUint32(0, false).toString(16));
u8[0] = 0x99;
console.log(i32[0], dv.getUint8(0));
dv.setUint16(4, 0xABCD, false);
console.log(i32[1], u8[4], u8[5]);
const sub = i32.subarray(1);
sub[0] = 7;
console.log(i32.join(","), sub.join(","), sub.byteOffset, sub.length, sub.buffer === ab, sub.buffer === i32.buffer);
const big = new BigUint64Array(ab);
big[0] = 18446744073709551615n;
console.log(i32[0], u8.slice(0, 4).join(","), dv.getBigUint64(0, true));
const ab2 = new ArrayBuffer(8);
const u16 = new Uint16Array(ab2);
const u8b = new Uint8Array(ab2);
u16[1] = 0x0201;
console.log(u8b.join(","));
u8b[2] = 0xff;
console.log(u16[1]);
console.log(new Uint8Array(ab).byteOffset, new Uint8Array(ab, 4).byteOffset, sub.byteOffset);
"#,
    ),
    (
        "d0-dataview-float16",
        r#"const ab = new ArrayBuffer(16);
const dv = new DataView(ab);
console.log(typeof dv.getFloat16, typeof dv.setFloat16);
console.log(DataView.prototype.getFloat16.length, DataView.prototype.setFloat16.length);
console.log(Object.getOwnPropertyNames(DataView.prototype).join(","));
console.log(Object.getOwnPropertySymbols(DataView.prototype).map(String).join(","));
console.log(Object.prototype.toString.call(DataView.prototype));
const vals = [0, -0, 1, -1, 1.5, 0.1, 1 / 3, 65504, 65519, 65520, 65536, -65520, 1e-8, 2 ** -24, 2 ** -25, 2 ** -14, 1.0009765625, 1.00048828125, 1.00146484375, NaN, Infinity, -Infinity];
for (const v of vals) {
  dv.setFloat16(0, v, true);
  const got = dv.getFloat16(0, true);
  console.log(Object.is(got, -0) ? "-0" : String(got));
}
dv.setFloat16(0, 1.5, true);
console.log(new Uint8Array(ab, 0, 2).join(","));
dv.setFloat16(0, 1.5, false);
console.log(new Uint8Array(ab, 0, 2).join(","));
for (const [b0, b1] of [[0x00, 0x3c], [0x00, 0x7e], [0x01, 0x7e], [0xff, 0x7b], [0x00, 0xfc], [0x00, 0x80], [0x00, 0x00], [0x01, 0x04]]) {
  new Uint8Array(ab)[0] = b0; new Uint8Array(ab)[1] = b1;
  const be = dv.getFloat16(0, false), le = dv.getFloat16(0, true);
  console.log(Number.isNaN(be) ? "NaN" : String(be * 16777216), Number.isNaN(le) ? "NaN" : String(le * 16777216));
}
try { dv.setFloat16(0, 1n); } catch (e) { console.log(e.name); }
try { dv.setInt32(0, 1n); } catch (e) { console.log(e.name); }
try { dv.setUint8(0, -1n); } catch (e) { console.log(e.name); }
try { dv.getInt8(0n); } catch (e) { console.log(e.name); }
try { new DataView(ab, 1n); } catch (e) { console.log(e.name); }
try { Object.getOwnPropertyDescriptor(DataView.prototype, "byteLength").get.call(new Uint8Array(2)); } catch (e) { console.log(e.name); }
console.log(dv.byteLength, dv.byteOffset, dv.buffer === ab);
const dv2 = new DataView(ab, 4, 8);
console.log(dv2.byteOffset, dv2.byteLength);
"#,
    ),
    (
        "d0-typed-array-prototype-audit",
        r#"const n = new Int32Array([5, 6, 7, 8]);
console.log(n.join(), n.join("-"), n.join(3), n.join(undefined), n.join(null));
console.log(n.toString(), n.toString("-"));
console.log(n.includes(6), n.includes(6, 2), n.includes(6, -3), n.includes("6"), n.includes(6n));
console.log(n.indexOf(6), n.indexOf(6, 2), n.indexOf(6, -3), n.indexOf("6"), n.indexOf(6n));
console.log(n.lastIndexOf(6), n.lastIndexOf(6, -3), n.lastIndexOf(6, -5), n.lastIndexOf(6, 100), n.lastIndexOf(6n, 100));
console.log(n.findLast((x) => x > 5), n.findLastIndex((x) => x > 5), n.findLast((x) => x > 100), n.findLastIndex((x) => x > 100));
n.findLast(function (x, i, a) { console.log(x, i, a === n); return false; });
console.log(n.every((x) => x > 0), n.every((x) => x > 5), new Int32Array(0).every(() => false));
console.log(n.some((x) => x > 7), n.some((x) => x > 8), new Int32Array(0).some(() => true));
console.log(n.reduceRight((a, b) => a + "-" + b), n.reduceRight((a, b) => a - b, 100));
console.log([...n.entries()].map((p) => p.join(":")).join(","));
console.log([...n.keys()].join(","), [...n.values()].join(","), [...n].join(","));
console.log(n[Symbol.iterator] === n.values);
const b = new BigInt64Array([1n, 2n, 3n]);
console.log([...b].join(","), [...b.entries()].map((p) => p[0] + ":" + p[1]).join(","), [...b.keys()].join(","));
console.log(b[Symbol.iterator] === b.values, b.join(), b.toString(), b.join(2n));
console.log(b.findLast((x) => x < 3n), b.findLastIndex((x) => x < 3n), b.includes(2n), b.indexOf(2n), b.lastIndexOf(1n));
const u8 = new Uint8Array([1, 2, 3]);
console.log([...u8].join(","), [...u8.entries()].map((p) => p.join(":")).join(";"), [...u8.keys()].join(","));
console.log(u8[Symbol.iterator] === u8.values);
const it = u8.values();
console.log(typeof it.next, it.next().value, [...it].join(","), Object.prototype.toString.call(u8.values()));
const m = new Int32Array([1, 2, 3]);
const it2 = m.values(); m[1] = 9;
console.log([...it2].join(","));
try { n.findLast(1); } catch (e) { console.log(e.name); }
try { n.findLastIndex(1); } catch (e) { console.log(e.name); }
try { new Int32Array(0).reduceRight((a, b) => a + b); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        "d0-typed-array-mixed-conversions",
        r#"const big = new BigInt64Array([1n, 2n]);
const ints = new Int32Array([1, 2]);
const cases = [
  ["Int32Array from big", () => new Int32Array(big)],
  ["Uint8Array from big", () => new Uint8Array(big)],
  ["Float64Array from big", () => new Float64Array(big)],
  ["Uint8ClampedArray from big", () => new Uint8ClampedArray(big)],
  ["BigInt64Array from ints", () => new BigInt64Array(ints)],
  ["BigUint64Array from ints", () => new BigUint64Array(ints)],
  ["Int32Array.from big", () => Int32Array.from(big)],
  ["Uint8Array.from big", () => Uint8Array.from(big)],
  ["Uint8Array.of big", () => Uint8Array.of(1n)],
  ["Uint8Array ctor mix", () => new Uint8Array([1, 2n])],
  ["Uint8Array set array", () => new Uint8Array(2).set([1n])],
  ["Uint8Array set big", () => new Uint8Array(2).set(big)],
  ["Uint8Array fill big", () => new Uint8Array(2).fill(1n)],
  ["Int32Array set big", () => new Int32Array(2).set(big)],
  ["Int32Array fill big", () => new Int32Array(2).fill(1n)],
  ["BigInt64Array set ints", () => new BigInt64Array(2).set(ints)],
  ["BigInt64Array fill num", () => new BigInt64Array(2).fill(1)],
  ["Uint8Array map big", () => new Uint8Array(1).map(() => 1n)],
  ["Int32Array map big", () => new Int32Array(1).map(() => 1n)],
  ["BigInt64Array map num", () => new BigInt64Array(1).map(() => 1)],
  ["BigInt64Array from map num", () => BigInt64Array.from([1], (x) => x)],
];
for (const [name, fn] of cases) {
  try { fn(); console.log(name, "ok"); } catch (e) { console.log(name, e.name); }
}
for (const m of ["setInt8", "setUint8", "setInt16", "setUint16", "setInt32", "setUint32", "setFloat32", "setFloat64", "setFloat16"]) {
  try { const dv = new DataView(new ArrayBuffer(8)); dv[m](0, 1n); console.log(m, "ok"); } catch (e) { console.log(m, e.name); }
}
for (const m of ["setBigInt64", "setBigUint64"]) {
  try { const dv = new DataView(new ArrayBuffer(8)); dv[m](0, 1); console.log(m, "ok"); } catch (e) { console.log(m, e.name); }
}
console.log(new Uint8Array(ints).join(","), new Int32Array(new Uint8Array([1, 2])).join(","));
console.log(new BigInt64Array(BigInt64Array.from([1, 2], (x) => BigInt(x))).join(","));
console.log(new Uint8Array([1.9, -1, 257]).join(","), new Uint8Array(Array.from(big).map(Number)).join(","));
console.log(Uint8Array.from([1n], (x) => 1).join(","), Uint8Array.from("12").join(","));
"#,
    ),
    (
        "d0-typed-array-copy-methods",
        r#"const n = new Int16Array([5, 1, 4, 1]);
console.log(n.toSorted().join(","), n.join(","));
console.log(n.toSorted((a, b) => b - a).join(","));
console.log(n.toReversed().join(","), n.join(","));
console.log(n.with(-1, 9).join(","), n.join(","));
try { n.with(4, 0); } catch (e) { console.log(e.name); }
console.log(n.sort().join(","), n.join(","));
console.log(new Float64Array([3, NaN, 1, -Infinity, 2]).sort().join(","));
console.log(new Float32Array([1.5, -2.5, 3.5]).sort((a, b) => b - a).join(","));
const b = new BigInt64Array([3n, 1n, 2n]);
console.log(b.toSorted().join(","), b.toReversed().join(","), b.with(0, 9n).join(","), b.sort().join(","));
console.log(b.toSorted((x, y) => x < y ? 1 : -1).join(","));
"#,
    ),
    (
        "d0-typed-array-tolocalestring",
        r#"const f = new Float64Array([1000, 2000, 12345.5]);
console.log(f.toLocaleString("en-US"));
console.log(new Float64Array([1000, 2000]).toLocaleString("de-DE"));
console.log(new Float64Array([1000, 2000]).toLocaleString("fr-FR"));
console.log(new Float64Array([100000, 200000]).toLocaleString("hi-IN"));
console.log(new Float64Array([1000, 2000]).toLocaleString("en-US", { useGrouping: false }));
console.log(new Float64Array([0, -0, NaN, Infinity, -Infinity]).toLocaleString("en-US"));
console.log(new BigInt64Array([1234567n]).toLocaleString("en-US"));
console.log(new BigInt64Array([-1234567n]).toLocaleString("de-DE"));
console.log(new Uint8Array([1, 2, 3]).toLocaleString("en-US"));
console.log("empty:" + new Int16Array([]).toLocaleString("en-US") + "!");
"#,
    ),
    (
        "d0-typed-array-prototype-shape-node",
        r#"const taProto = Object.getPrototypeOf(Uint8Array.prototype);
console.log(Object.getOwnPropertyNames(Uint8Array.prototype).join(","));
console.log(Object.getOwnPropertyNames(taProto).join(","));
console.log(Object.getOwnPropertyNames(Float16Array.prototype).join(","));
console.log(Object.getOwnPropertyNames(DataView.prototype).join(","));
console.log(typeof Uint8Array.prototype.set, Uint8Array.prototype.hasOwnProperty("set"), taProto.hasOwnProperty("set"));
console.log(typeof Uint8Array.prototype.toSpliced);
console.log(Object.getOwnPropertyDescriptor(taProto, "length").get.call(new Uint8Array(3)));
console.log(Float16Array.BYTES_PER_ELEMENT, new Float16Array([1.5, 1 / 3, 65504, 65520, -0]).join(","));
console.log(Object.prototype.toString.call(new Float16Array([1])), new Float16Array([1, 2]).buffer.byteLength);
console.log(new Float16Array([1.5]).toLocaleString("en-US"));
"#,
    ),
    (
        "d0-typed-array-conversion-edges",
        r#"const cases = [
  ["int from Symbol", () => new Int32Array([Symbol("x")])],
  ["u8 from Symbol", () => new Uint8Array([Symbol("x")])],
  ["u8 fill Symbol", () => new Uint8Array(2).fill(Symbol())],
  ["int from boxed BigInt", () => new Int32Array([Object(1n)])],
  ["bigint from number", () => new BigInt64Array([1])],
  ["bigint from bad string", () => new BigInt64Array(["x"])],
  ["bigint from boxed bigint", () => new BigInt64Array([Object(1n)])],
  ["bigint from boxed num", () => new BigInt64Array([Object(1)])],
  ["int from valueOf", () => new Int32Array([{ valueOf() { return 5; } }])],
  ["u8 from valueOf", () => new Uint8Array([{ valueOf() { return 257; } }])],
  ["dataview setInt8 symbol", () => new DataView(new ArrayBuffer(8)).setInt8(0, Symbol())],
  ["dataview setInt8 boxed bigint", () => new DataView(new ArrayBuffer(8)).setInt8(0, Object(1n))],
  ["dataview setBigInt64 boxed bigint", () => new DataView(new ArrayBuffer(8)).setBigInt64(0, Object(1n))],
  ["dataview setBigInt64 number", () => new DataView(new ArrayBuffer(8)).setBigInt64(0, 1)],
  ["dataview setBigInt64 bool", () => new DataView(new ArrayBuffer(8)).setBigInt64(0, true)],
  ["dataview offset symbol", () => new DataView(new ArrayBuffer(8)).getInt8(Symbol())],
  ["dataview offset boxed bigint", () => new DataView(new ArrayBuffer(8)).getInt8(Object(1n))],
  ["dataview ctor boxed bigint", () => new DataView(new ArrayBuffer(8), Object(1n))],
  ["dataview setBigUint64 bad string", () => new DataView(new ArrayBuffer(8)).setBigUint64(0, "x")],
  ["u8 from string12", () => new Uint8Array(["12"])],
];
for (const [name, fn] of cases) {
  try { fn(); console.log(name, "ok"); } catch (e) { console.log(name, e.name); }
}
"#,
    ),
    (
        // Concrete typed-array constructors share one %TypedArray%
        // constructor: from/of are inherited (not own), the abstract
        // constructor rejects construction like Node, and `this`
        // selects the result kind.
        "d0-typedarray-ctor-inheritance",
        r#"const TA = Object.getPrototypeOf(Uint8Array);
console.log(typeof TA, TA === Object.getPrototypeOf(Int32Array), TA === Object.getPrototypeOf(Float16Array));
console.log(Object.getOwnPropertyNames(Uint8Array).join(","));
console.log(Object.getOwnPropertyNames(TA).join(","));
console.log(TA.name, TA.length);
console.log(Uint8Array.from === TA.from, Uint8Array.of === TA.of, Int32Array.from === TA.from);
console.log(Object.getPrototypeOf(TA) === Function.prototype, Object.getPrototypeOf(TA.prototype) === Object.prototype);
try { TA(); } catch (e) { console.log(e.name + ":" + e.message); }
try { new TA(); } catch (e) { console.log(e.name + ":" + e.message); }
console.log(TA.from.call(Int32Array, [1, 2]).join(","));
console.log(TA.of.call(Float64Array, 1.5, 2.5).join(","));
console.log(TA.from.length, TA.from.name, TA.of.length, TA.of.name);
console.log(Uint8Array.from.call(Int32Array, [3, 4]) instanceof Int32Array, Uint8Array.of.call(Uint8Array, 5) instanceof Uint8Array);
"#,
    ),
    (
        // Number.prototype.toLocaleString and BigInt.prototype.toLocaleString
        // share the locale pattern table (decimal/group separators,
        // minimumGroupingDigits for es/it/pt-PT/pl, Indian grouping),
        // including locale/options arguments and receiver checks.
        "d0-locale-number-bigint",
        r#"const n = 1234567.891;
const b = 1234567890123n;
for (const loc of ["en-US", "de-CH", "fr-CA", "es-ES", "it-IT", "pt-BR", "pt-PT", "nl-NL", "ru-RU", "sv-SE", "pl-PL", "tr-TR", "ja-JP"]) {
  console.log(loc + ":" + n.toLocaleString(loc) + "|" + b.toLocaleString(loc));
}
console.log((1234).toLocaleString("es-ES"), (12345).toLocaleString("es-ES"), (1234).toLocaleString("pt-PT"), (12345).toLocaleString("pt-PT"));
console.log((-1234).toLocaleString("de-DE"), (0).toLocaleString("en-US"), (-0).toLocaleString("en-US"), (NaN).toLocaleString("en-US"), (Infinity).toLocaleString("en-US"));
console.log((1234).toLocaleString("en-US", { useGrouping: false }));
console.log(Number.prototype.toLocaleString.call(new Number(1234)));
console.log(Number.prototype.toLocaleString === (5).toLocaleString, (5).toLocaleString.length, (5).toLocaleString.name);
console.log(BigInt.prototype.toLocaleString === (5n).toLocaleString, (5n).toLocaleString.length, (5n).toLocaleString.name);
console.log(BigInt.prototype.toLocaleString.call(1234567n, "de-DE"));
console.log(Object.getOwnPropertyNames(BigInt.prototype).join(","));
try { Number.prototype.toLocaleString.call("x"); } catch (e) { console.log(e.name); }
try { BigInt.prototype.toLocaleString.call(1); } catch (e) { console.log(e.name); }
"#,
    ),
    (
        // Negated v-mode classes accept single-code-point \q strings
        // (Node rejects only multi-code-point strings/property-of-strings),
        // and the backtracking repeat bound now covers 10001 copies.
        "d0-regexp-v-negated-quantifier-bounds",
        r#"const r = new RegExp("[^\\q{a}]", "v");
console.log(["a", "b", "ab", "c", "", "😀"].map(s => r.test(s) ? 1 : 0).join(""));
console.log(new RegExp("[^[\\q{a}]]", "v").test("b"), new RegExp("[^[\\q{a}]]", "v").test("a"));
for (const p of ["[^\\q{ab}]", "[^\\q{a|ab}]", "[^\\q{|a}]", "[^\\p{Basic_Emoji}]"]) {
  try { new RegExp(p, "v"); console.log("ok"); } catch (e) { console.log(e.name); }
}
console.log("qbt", /a{10001}(?=b)/.test("a".repeat(10001) + "b"), /a{0,10001}(?=b)/.test("a".repeat(10001) + "b"), /a{10001}(?=b)/.test("a"));
for (const p of ["a{2,1}", "a**"]) {
  try { new RegExp(p); console.log("ok"); } catch (e) { console.log(e.name); }
}
"#,
    ),
    (
        "d0-q13-class-fields-inheritance",
        r##"const log = [];
class Base {
  a = (log.push("base-a"), 1);
  b = this.a + 1;
  constructor() { log.push("base-ctor"); this.c = this.b + 1; }
  get d() { return this.c * 2; }
  set d(v) { log.push("set-d:" + v); }
}
class Der extends Base {
  a = 10;
  e = this.a + this.b;
  constructor(x) { super(); this.f = x; log.push("der-ctor"); }
  m() { return super.d; }
}
log.push("define");
const d = new Der(5);
console.log(d.a, d.b, d.c, d.d, d.e, d.f);
console.log(d.m());
console.log(log.join(","));
console.log(Object.keys(d).join(","), "a" in d, d.hasOwnProperty("d"));
class Over {
  constructor() { this.x = 1; }
  get x() { return "get"; }
  set x(v) { console.log("over setter", v); }
}
const o = new Over();
console.log(o.x);
"##,
    ),
    (
        "d0-q13-class-private-brands",
        r##"class Box {
  #v = 0;
  static #count = 0;
  constructor(v) { this.#v = v; Box.#count++; }
  get value() { return this.#v; }
  #inc(n) { this.#v += n; return this.#v; }
  bump(n) { return this.#inc(n); }
  static has(o) { return #v in o; }
  static get count() { return Box.#count; }
  static #secret() { return "s"; }
  static secret() { return Box.#secret(); }
  #gen() { return this.#v * 2; }
  *iter() { yield this.#gen(); yield this.#v; }
}
const b = new Box(3);
console.log(b.value, b.bump(4), Box.has(b), Box.has({}), Box.count, Box.secret());
console.log([...b.iter()].join(","));
const proto = Object.getOwnPropertyDescriptor(Box.prototype, "value");
console.log(typeof proto.get, Object.getOwnPropertyNames(Box.prototype).join(","));
class Sub extends Box { #v = 99; get own() { return this.#v; } }
const s = new Sub(1);
console.log(s.value, s.own, Box.has(s));
try { new (class { m(o) { return o.value; } })(Box); } catch (e) { console.log(e.name); }
"##,
    ),
    (
        "d0-q13-class-accessors-computed",
        r##"const sym = Symbol("s");
const key = "comp";
class A {
  ["a" + 1]() { return "a1"; }
  get [key]() { return "get:" + this.base; }
  set [key](v) { this.base = v; }
  get [sym]() { return 7; }
  base = "init";
  static get ["st" + "atic"]() { return "S"; }
}
const a = new A();
console.log(a.a1(), a.comp, a[sym], A.static);
a.comp = "changed";
console.log(a.comp, a.base);
const desc = Object.getOwnPropertyDescriptor(A.prototype, "comp");
console.log(typeof desc.get, typeof desc.set, desc.enumerable, desc.configurable);
class B extends A {
  get comp2() { return super.comp + "!"; }
  get comp() { return "B:" + super.comp; }
}
const b = new B();
console.log(b.comp2, b.comp);
const c = { __proto__: { get x() { return this.y; } }, y: 5 };
console.log(c.x);
const multi = { get a() { return 1; }, set a(v) { this.b = v; }, b: 0 };
multi.a = 9;
console.log(multi.a, multi.b);
"##,
    ),
    (
        "d0-q13-class-static-blocks",
        r##"const log = [];
class C {
  static x = (log.push("field-x"), 1);
  static { log.push("block1"); this.y = this.x + 1; }
  static z = 10;
  static { log.push("block2"); this["w" + 1] = this.z * 2; }
  static { const self = this; self.self = self === C; }
  static method() { return this.name + ":" + this.y; }
}
console.log(log.join(","));
console.log(C.x, C.y, C.z, C.w1, C.self, C.method());
class D extends C {
  static { log.push("D-block"); }
  static d = 5;
}
console.log(log.join(","), D.x, D.d, D.self, D.method());
const obj = class Named {
  static name2 = typeof Named;
  static selfRef() { return Named; }
};
console.log(obj.name, obj.name2, obj.selfRef() === obj);
console.log(typeof class {}.constructor, new (class { static t = 1; })().constructor.t);
"##,
    ),
    (
        "d0-q13-class-ctor-return",
        r##"class Base { constructor() { this.kind = "base"; return { kind: "override", from: "base" }; } }
console.log(new Base().kind, new Base().from);
class Derived extends Base { constructor() { super(); this.kind = "derived"; } }
console.log(new Derived().kind);
class Prim { constructor() { return 42; } }
const p = new Prim();
console.log(typeof p, p instanceof Prim);
class RetBase { constructor() { this.a = 1; } }
class RetDer extends RetBase { constructor() { super(); this.c = 3; } }
const r = new RetDer();
console.log(r.a, r.c, r instanceof RetDer, r instanceof RetBase);
function F() { this.x = 1; return { y: 2 }; }
console.log(JSON.stringify(new F()));
function G() { if (new.target === G) return { tag: "g" }; return 5; }
console.log(JSON.stringify(new G()), G());
"##,
    ),
    (
        "d0-q13-class-names-props",
        r##"const anon = class { foo() {} };
const named = class Expr { bar() { return Expr; } };
console.log(anon.name, named.name, new named().bar() === named);
console.log(anon.prototype.foo.name, new named().bar.name);
const obj = { m() {}, get g() { return 1; }, ["c"]() {} };
console.log(obj.m.name, Object.getOwnPropertyDescriptor(obj, "g").get.name, obj.c.name);
const f = function() {};
console.log(f.name === "", typeof f.name);
console.log(Object.getOwnPropertyNames(class A { static s() {} m() {} }).sort().join(","));
class B { static #p = 1; static get p() { return B.#p; } }
console.log(B.p, Object.getOwnPropertyNames(B).includes("#p"));
const C = class { constructor() { this.x = 1; } };
console.log(C.length, C.prototype.constructor === C);
console.log(String(class D {}), String(class {}));
"##,
    ),
    (
        "d0-q13-class-extends-error",
        r##"class MyErr extends Error {
  constructor(m, opts) { super(m, opts); this.name = "MyErr"; }
  describe() { return this.name + ": " + this.message; }
}
const e = new MyErr("bad", { cause: new Error("root") });
console.log(e instanceof MyErr, e instanceof Error, e.name, e.message, e.cause.message);
console.log(e.describe(), Object.prototype.toString.call(e));
class SubErr extends MyErr { constructor() { super("sub"); } }
const s = new SubErr();
console.log(s instanceof SubErr, s instanceof MyErr, s instanceof Error, s.name, s.message);
const te = new TypeError("t");
console.log(te.name, te.message, te instanceof Error, te instanceof TypeError, TypeError.prototype.name);
class A extends Error {}
console.log(new A("x").name, new A().message === "");
"##,
    ),
    (
        "d0-q13-gen-protocol",
        r##"function* inner() {
  try {
    const a = yield 1;
    const b = yield a + 1;
    return a + b;
  } finally {
    console.log("inner-finally");
  }
}
function* outer() {
  const r = yield* inner();
  console.log("got", r);
  yield r * 10;
  return "outer-done";
}
const it = outer();
console.log(JSON.stringify(it.next()));
console.log(JSON.stringify(it.next(5)));
console.log(JSON.stringify(it.next(7)));
console.log(JSON.stringify(it.next()));
console.log(JSON.stringify(it.next()));
console.log(JSON.stringify(it.return("early")));
console.log([...outer()].join(","));
console.log(Object.prototype.toString.call(it), typeof it[Symbol.iterator], it[Symbol.iterator]() === it);
console.log(it instanceof Object);
"##,
    ),
    (
        "d0-q13-gen-resume",
        r##"function* g() {
  console.log("start");
  const x = yield "a";
  console.log("got", x);
  try { yield "b"; } catch (e) { console.log("caught", e); }
  yield "c";
  return "ret";
}
const g1 = g();
console.log(JSON.stringify(g1.next("ignored")));
console.log(JSON.stringify(g1.next("X")));
console.log(JSON.stringify(g1.throw("boom")));
console.log(JSON.stringify(g1.next()));
const g2 = g();
console.log(JSON.stringify(g2.return(99)));
console.log(JSON.stringify(g2.next()));
const g3 = g();
try { g3.throw("before"); } catch (e) { console.log("pre-throw", e); }
console.log(JSON.stringify(g3.next()));
const g4 = g();
g4.next();
try { g4.throw(new Error("bad")); } catch (e) { console.log("outside", e.message); }
console.log(JSON.stringify(g4.next()));
const g5 = (function* () { yield 1; })();
console.log(g5[Symbol.toStringTag], Object.getPrototypeOf(g5) === g5.constructor.prototype);
"##,
    ),
    (
        "d0-q13-iter-helpers",
        r##"const src = [1, 2, 3, 4, 5, 6];
console.log(src.values().map((x) => x * 2).toArray().join(","));
console.log(src.values().filter((x) => x % 2 === 0).toArray().join(","));
console.log(src.values().take(3).toArray().join(","));
console.log(src.values().drop(4).toArray().join(","));
console.log(src.values().flatMap((x) => [x, -x]).take(4).toArray().join(","));
console.log(src.values().reduce((a, b) => a + b, 10), src.values().reduce((a, b) => a + b));
console.log(src.values().some((x) => x > 5), src.values().every((x) => x > 0));
console.log(src.values().find((x) => x > 3), src.values().find((x) => x > 9));
const seen = [];
src.values().map((x) => { seen.push(x); return x; }).take(2).toArray();
console.log(seen.join(","));
console.log(Object.prototype.toString.call(src.values().map((x) => x)));
console.log(Iterator.from(src).toArray().join(","));
console.log(Iterator.from({ next() { return { value: 1, done: false }; } }).take(2).toArray().join(","));
Iterator.from({ next() { return { value: 1, done: false }; } }).take(2).forEach((x) => seen.push("f" + x));
console.log(seen.join(","));
console.log([...src.values().map((x) => x + 1)].join(","));
"##,
    ),
    (
        "d0-q13-iter-custom-iterable",
        r##"const log = [];
function makeIterable(n) {
  return {
    [Symbol.iterator]() {
      let i = 0;
      log.push("iter");
      return {
        next() { return i < n ? { value: i++, done: false } : { done: true }; },
        return() { log.push("return"); return { done: true }; },
      };
    },
  };
}
console.log([...makeIterable(3)].join(","));
const [a, ...rest] = makeIterable(4);
console.log(a, rest.join(","));
const out = [];
for (const v of makeIterable(3)) out.push(v * 2);
console.log(out.join(","));
console.log(Array.from(makeIterable(3)).join(","), Array.from(makeIterable(2), (x) => x + 10).join(","));
console.log(JSON.stringify(new Set(makeIterable(3))), JSON.stringify(new Map(makeIterable(3).entries ? [] : [[1, 2]])));
const closed = [];
const iter = {
  [Symbol.iterator]() {
    let i = 0;
    return {
      next() { return { value: ++i, done: false }; },
      return() { closed.push("closed"); return {}; },
    };
  },
};
try { const [x, y] = iter; console.log("never"); } catch (e) { console.log("err", e.name); }
console.log(closed.join(","));
const mid = {
  [Symbol.iterator]() {
    let i = 0;
    return { next() { return i < 5 ? { value: ++i, done: false } : { done: true }; }, return() { closed.push("mid"); return {}; } };
  },
};
for (const x of mid) { if (x === 2) break; }
console.log(closed.join(","), log.join(","));
const badNext = { [Symbol.iterator]() { return { next() { return 5; } }; } };
try { [...badNext]; } catch (e) { console.log("badnext", e.name); }
const noNext = { [Symbol.iterator]() { return {}; } };
try { [...noNext]; } catch (e) { console.log("nonext", e.name); }
"##,
    ),
    (
        "d0-q13-gen-yield-star-protocol",
        r##"const log = [];
const delegate = {
  [Symbol.iterator]() {
    let i = 0;
    return {
      next(v) { log.push("next:" + v); return i++ < 2 ? { value: "v" + i, done: false } : { value: "end", done: true }; },
      return(v) { log.push("return:" + v); return { value: "r", done: true }; },
      throw(e) { log.push("throw:" + e); return { value: "t", done: false }; },
    };
  },
};
function* g() { const r = yield* delegate; yield "after:" + r; }
const it = g();
console.log(JSON.stringify(it.next()));
console.log(JSON.stringify(it.next("s")));
console.log(JSON.stringify(it.throw("E")));
console.log(JSON.stringify(it.next()));
console.log(JSON.stringify(it.return("R")));
console.log(log.join("|"));
function* gen2() { yield 1; yield 2; return "ret"; }
function* wrap() { const r = yield* gen2(); return "wrapped:" + r; }
const w = wrap();
console.log(JSON.stringify(w.next()), JSON.stringify(w.next()), JSON.stringify(w.next()));
function* gen3() { try { yield 1; yield 2; } finally { console.log("g3-fin"); } }
function* wrap3() { yield* gen3(); }
const w3 = wrap3();
console.log(JSON.stringify(w3.next()));
console.log(JSON.stringify(w3.return("stop")));
"##,
    ),
    (
        "d0-q13-iter-array-map-live",
        r##"const a = [1, 2, 3];
const it = a.values();
a[1] = 20;
a.push(4);
console.log(it.next().value, it.next().value, it.next().value, it.next().value, it.next().done);
const b = [1, 2, 3, 4];
const out = [];
for (const v of b.values()) { out.push(v); if (v === 2) { b.length = 2; } }
console.log(out.join(","));
const m = new Map([["a", 1], ["b", 2], ["c", 3]]);
const seen = [];
for (const [k, v] of m) { seen.push(k + v); }
m.delete("b");
m.set("d", 4);
console.log(seen.join(","), m.size, [...m.keys()].join(","));
const s = new Set([1, 2, 3]);
const seenS = [];
for (const v of s) { seenS.push(v); }
s.delete(2);
s.add(4);
console.log(seenS.join(","), [...s].join(","));
const e = Object.entries({ x: 1, y: 2 });
console.log(e.map((p) => p[0] + p[1]).join(","));
const ent = a.entries();
console.log(JSON.stringify(ent.next()), a.keys().next().value);
console.log([...new Map([[1, "a"]]).entries()][0].join(":"));
"##,
    ),
    (
        "d0-q13-iter-async-protocol",
        r##"const log = [];
const asyncIterable = {
  [Symbol.asyncIterator]() {
    let i = 0;
    return {
      async next() { log.push("next" + i); return { value: i++ * 10, done: i > 3 }; },
      async return() { log.push("return"); return { done: true }; },
    };
  },
};
async function run() {
  for await (const v of asyncIterable) {
    log.push("got" + v);
    if (v === 10) break;
  }
  console.log(log.join(","));
  const sync = [Promise.resolve("p1"), "p2"];
  const got = [];
  for await (const v of sync) got.push(v);
  console.log(got.join(","));
  async function* agen() { yield 1; yield Promise.resolve(2); return 3; }
  const it = agen();
  console.log(JSON.stringify(await it.next()), JSON.stringify(await it.next()), JSON.stringify(await it.next()));
  for await (const v of agen()) log.push("a" + v);
  console.log(log.join(","));
  let dc = 0;
  const direct = {
    [Symbol.asyncIterator]() { return { next: () => Promise.resolve({ value: "x", done: ++dc > 1 }), return: () => Promise.resolve({ done: true }) }; },
  };
  for await (const v of direct) { log.push("d" + v); }
  console.log(log.join(","));
}
run().then(() => console.log("done"));
console.log("sync");
"##,
    ),
    (
        "d0-q13-json-tojson-replacer",
        r##"const log = [];
const obj = {
  a: 1,
  b: { toJSON(k) { log.push("toJSON:" + k); return { x: 1, toJSON: undefined }; } },
  c: [{ toJSON() { return "arr"; } }],
  d: undefined, e: () => 1, f: Symbol("s"),
  g: { toJSON(k, v) { return k + ":" + (typeof v); } },
};
console.log(JSON.stringify(obj));
console.log(JSON.stringify(obj, (k, v) => { if (typeof v === "number") return v * 2; return v; }));
console.log(JSON.stringify({ a: 1, b: 2 }, ["b"]), JSON.stringify({ a: 1, b: 2 }, ["b", "a"]));
const nested = { a: 1, b: { c: 2, d: 3 } };
console.log(JSON.stringify(nested, (k, v) => (k === "c" ? undefined : v)));
console.log(JSON.stringify([1, undefined, () => 1, Symbol()]), JSON.stringify({ u: undefined }));
console.log(JSON.stringify({ n: NaN, i: Infinity, z: -0, s: "x" }));
console.log(JSON.stringify(new Number(3)), JSON.stringify(new String("s")), JSON.stringify(new Boolean(false)));
try { JSON.stringify({ b: 1n }); } catch (e) { console.log("bigint", e.name); }
const cyc = { a: 1 }; cyc.self = cyc;
try { JSON.stringify(cyc); } catch (e) { console.log("cycle", e.name); }
console.log(log.join(","));
"##,
    ),
    (
        "d0-q13-json-space-escape",
        r##"console.log(JSON.stringify({ a: [1, { b: 2 }] }, null, 2));
console.log(JSON.stringify({ a: 1 }, null, "--"));
console.log(JSON.stringify({ a: 1 }, null, "0123456789abcdef"));
console.log(JSON.stringify({ a: 1 }, null, 20));
console.log(JSON.stringify({ a: 1 }, null, 0), JSON.stringify({ a: 1 }, null, -1), JSON.stringify({ a: 1 }, null, ""));
console.log(JSON.stringify("a\"b\\c\n\t\r\b\f\x00\x1f"));
console.log(JSON.stringify("\u2028\u2029"), JSON.stringify("\ud800"), JSON.stringify("\udc00\ud800"));
console.log(JSON.stringify("é😀"), JSON.stringify("</script>"));
console.log(JSON.stringify([1, 2], null, 1), JSON.stringify({}, null, 2), JSON.stringify([], null, 2));
console.log(JSON.stringify({ a: 1, b: 2 }, null, "\t"));
console.log(JSON.stringify("quote'apos"), JSON.stringify({ "key\n": "v" }));
console.log(JSON.stringify(Object.create(null, { x: { value: 1, enumerable: true } })));
"##,
    ),
    (
        "d0-q13-json-reviver-this",
        r##"const seen = [];
const data = '{"a":1,"b":{"c":2,"d":[3,4]},"e":null}';
const res = JSON.parse(data, function (k, v) {
  seen.push(k + ":" + (this === undefined ? "u" : typeof this));
  if (k === "c") return undefined;
  if (v === null) return "was-null";
  return v;
});
console.log(JSON.stringify(res));
console.log(seen.join(","));
console.log(JSON.parse("5", (k, v) => k === "" ? v * 2 : v));
console.log(JSON.parse('{"__proto__": {"x": 1}}').__proto__, Object.keys(JSON.parse('{"__proto__": 1}')));
const order = [];
JSON.parse('{"a":1,"b":2,"a":3}', (k, v) => { order.push(k); return v; });
console.log(order.join(","));
console.log(JSON.parse("true"), JSON.parse('"s"'), JSON.parse("null"), JSON.parse("-1.5e2"));
try { JSON.parse("{bad}"); } catch (e) { console.log(e.name, e instanceof SyntaxError); }
try { JSON.parse(""); } catch (e) { console.log("empty", e.name); }
try { JSON.parse("[1,]"); } catch (e) { console.log("trailing", e.name); }
console.log(JSON.parse("[1,2]", (k, v) => Array.isArray(v) ? v.concat(v) : v).join(","));
"##,
    ),
    (
        "d0-q13-json-typed-roundtrip",
        r##"const d = new Date(Date.UTC(2020, 0, 2, 3, 4, 5, 6));
console.log(JSON.stringify({ d }), JSON.stringify(d));
console.log(JSON.stringify(new Map([[1, 2]])), JSON.stringify(new Set([1, 2])));
const u8 = new Uint8Array([1, 2, 255]);
console.log(JSON.stringify(u8), JSON.stringify({ u: u8 }));
console.log(JSON.stringify(new Int8Array([-1, 2])));
try { JSON.stringify(new BigInt64Array([1n])); } catch (e) { console.log("bigint-json", e.name); }
console.log(JSON.stringify(new Error("m")), JSON.stringify(/ab/gi));
class P { constructor() { this.a = 1; } toJSON() { return { custom: true }; } }
console.log(JSON.stringify({ p: new P(), q: [new P()] }));
const parsed = JSON.parse('{"d":"2020-01-02T03:04:05.006Z"}', (k, v) => k === "d" ? new Date(v) : v);
console.log(parsed.d instanceof Date, parsed.d.toISOString());
console.log(JSON.stringify({ a: 1, toJSON() { return [1, { b: 2 }]; } }));
const holder = { toJSON() { return this === holder ? "self" : "other"; } };
console.log(JSON.stringify(holder));
console.log(JSON.stringify([holder, { nested: holder }]));
"##,
    ),
    (
        "d0-q13-promise-allsettled",
        r##"const order = [];
const thenable = { then(res) { order.push("thenable"); res("T"); } };
const p = Promise.allSettled([
  Promise.resolve(1),
  Promise.reject(new Error("bad")),
  thenable,
  undefined,
]);
p.then((rs) => {
  console.log(rs.map((r) => r.status).join(","));
  console.log(rs[0].value, rs[1].reason.message, rs[2].value, rs[3].value);
  console.log(Object.keys(rs[0]).join(","), Object.keys(rs[1]).join(","));
});
order.push("sync");
queueMicrotask(() => order.push("qm1"));
Promise.resolve().then(() => order.push("mt1")).then(() => order.push("mt2"));
queueMicrotask(() => queueMicrotask(() => console.log(order.join(","))));
"##,
    ),
    (
        "d0-q13-promise-any",
        r##"const order = [];
const p = Promise.any([
  Promise.reject("a"),
  new Promise((res) => setTimeout(() => res("late"), 0)),
  Promise.reject("b"),
]);
p.then((v) => console.log("any", v));
Promise.any([]).catch((e) => {
  console.log(e instanceof AggregateError, e.name, e.message, e.errors.length);
});
Promise.any([Promise.reject(1), Promise.reject(2), Promise.reject(3)]).catch((e) => {
  console.log(JSON.stringify(e.errors), Array.isArray(e.errors));
  console.log(Object.prototype.toString.call(e), typeof e.stack);
});
Promise.any([Promise.reject("r"), Promise.resolve("ok"), Promise.resolve("later")]).then((v) => console.log("first", v));
console.log("sync");
queueMicrotask(() => order.push("q"));
Promise.resolve().then(() => { order.push("t"); console.log(order.join(",")); });
"##,
    ),
    (
        "d0-q13-promise-all-iterables",
        r##"function* gen() { yield Promise.resolve(1); yield 2; yield Promise.resolve(3); }
Promise.all(gen()).then((v) => console.log("gen", v.join(",")));
Promise.all(new Set([Promise.resolve("a"), "b"])).then((v) => console.log("set", v.join(",")));
Promise.all([]).then((v) => console.log("empty", v.length, Array.isArray(v)));
Promise.all("xy").then((v) => console.log("str", JSON.stringify(v)));
const sparse = [1, , 3];
Promise.all(sparse).then((v) => console.log("sparse", v.length, v.join(",")));
const iter = {
  [Symbol.iterator]() {
    let i = 0;
    return { next() { return i < 3 ? { value: Promise.resolve(i++), done: false } : { value: undefined, done: true }; }, return() { console.log("closed"); return { done: true }; } };
  },
};
Promise.all(iter).then((v) => console.log("custom", v.join(",")));
Promise.all([Promise.reject("e"), Promise.resolve(2)]).catch((e) => console.log("rej", e));
Promise.race([[1, 2], { then(r) { r("then"); } }]).then((v) => console.log("race", v));
"##,
    ),
    (
        "d0-q13-promise-subclass-ctor",
        r##"class MyPromise extends Promise {
  constructor(exec) { super((res, rej) => exec((v) => res(v + 100), rej)); }
}
const p = new MyPromise((res) => res(1));
console.log(p instanceof MyPromise, p instanceof Promise);
p.then((v) => { console.log("value", v, v instanceof MyPromise); });
class Basic extends Promise {}
const b = new Basic((r) => r(7));
console.log(b instanceof Basic, b instanceof Promise);
b.then((v) => console.log("basic", v));
Promise.resolve(1).finally(() => { throw new Error("fin"); }).catch((e) => console.log("finally throw", e.message));
"##,
    ),
    (
        "d0-q13-promise-thenable-get",
        r##"let calls = 0;
const thenable = { then(r) { calls++; r({ then(r2) { r2(42); } }); } };
Promise.resolve(thenable).then((v) => console.log("nested", v, calls));
const badThenable = { get then() { throw new Error("getter"); } };
Promise.resolve(badThenable).catch((e) => console.log("getter", e.message));
const twice = { then(r) { r(1); r(2); throw new Error("ignored"); } };
Promise.resolve(twice).then((v) => console.log("twice", v));
const lateThenable = { then(r) { setTimeout(() => r("late"), 0); } };
(async () => {
  console.log("before");
  const v = await lateThenable;
  console.log("await", v);
})();
console.log("sync");
Promise.resolve().then(() => console.log("tick"));
"##,
    ),
    (
        "d0-q13-promise-withresolvers-try",
        r##"const { promise, resolve, reject } = Promise.withResolvers();
console.log(typeof resolve, typeof reject, promise instanceof Promise);
promise.then((v) => console.log("resolved", v));
resolve(9);
const r2 = Promise.withResolvers();
r2.promise.catch((e) => console.log("rejected", e));
r2.reject("no");
if (typeof Promise.try === "function") {
  Promise.try(() => 1).then((v) => console.log("try", v));
  Promise.try(() => { throw new Error("boom"); }).catch((e) => console.log("try throw", e.message));
  Promise.try((a, b) => a + b, 3, 4).then((v) => console.log("try args", v));
} else {
  console.log("no Promise.try");
}
console.log("sync");
"##,
    ),
    (
        "d0-q13-promise-finally-ordering",
        r##"const log = [];
Promise.resolve(1)
  .finally(() => { log.push("f1"); })
  .then((v) => log.push("then1:" + v));
Promise.reject("x")
  .finally(() => { log.push("f2"); return Promise.resolve("ignored"); })
  .catch((v) => log.push("catch2:" + v));
Promise.resolve("p")
  .finally(() => new Promise((r) => setTimeout(() => { log.push("f3-resolve"); r(); }, 0)))
  .then((v) => log.push("then3:" + v));
Promise.resolve().then(() => log.push("tick"));
Promise.resolve().then(() => log.push("tick2"));
setTimeout(() => console.log(log.join("|")), 10);
"##,
    ),
    (
        "d0-q13-promise-race-iter-close",
        r##"const events = [];
function* mk() {
  try {
    yield Promise.resolve("a");
    yield new Promise((r) => setTimeout(() => r("b"), 0));
    yield "c";
  } finally {
    events.push("finally");
  }
}
Promise.race(mk()).then((v) => {
  console.log("race", v);
  setTimeout(() => console.log(events.join(",")), 5);
});
const bad = {
  [Symbol.iterator]() {
    let i = 0;
    return { next() { return { value: i++, done: i > 3 }; }, return() { events.push("closed-custom"); return {}; } };
  },
};
Promise.all([Promise.reject("fail"), bad]).catch((e) => {
  setTimeout(() => console.log("all", e, events.join(",")), 5);
});
"##,
    ),
    (
        "d0-q13-proxy-ownkeys-descriptors",
        r##"const target = { a: 1, b: 2 };
Object.defineProperty(target, "hidden", { value: 3, enumerable: false, configurable: false });
const log = [];
const p = new Proxy(target, {
  ownKeys(t) { log.push("ownKeys"); return Reflect.ownKeys(t); },
  getOwnPropertyDescriptor(t, k) { log.push("gopd:" + String(k)); return Reflect.getOwnPropertyDescriptor(t, k); },
  get(t, k, r) { log.push("get:" + String(k)); return Reflect.get(t, k, r); },
});
console.log(Object.keys(p).join(","));
console.log(JSON.stringify(Object.getOwnPropertyNames(p)));
console.log("a" in p, "hidden" in p, "z" in p);
console.log(p.a);
console.log(log.join("|"));
const bad = new Proxy({}, { ownKeys() { return ["x", "x"]; } });
try { Object.keys(bad); } catch (e) { console.log("dup", e.name); }
const bad2 = new Proxy({}, { ownKeys() { return [1]; } });
try { Object.getOwnPropertyNames(bad2); } catch (e) { console.log("nonstr", e.name); }
const nc = {};
Object.defineProperty(nc, "k", { value: 1, configurable: false });
const miss = new Proxy(nc, { ownKeys() { return []; } });
try { Object.keys(miss); } catch (e) { console.log("missing-nc", e.name); }
"##,
    ),
    (
        "d0-q13-proxy-construct-apply",
        r##"function Point(x, y) { this.x = x; this.y = y; }
Point.prototype.tag = "P";
const P2 = new Proxy(Point, {
  construct(t, args, nt) {
    console.log("construct", args.join(","), nt === P2, nt === Point);
    const o = Reflect.construct(t, args, nt);
    o.trapped = true;
    return o;
  },
});
const p = new P2(1, 2);
console.log(p.x, p.y, p.tag, p.trapped, p instanceof P2, p instanceof Point);
class Q { constructor(a) { this.a = a; } }
class R {}
const PQ = new Proxy(Q, { construct(t, args, nt) { return Reflect.construct(t, [args[0] * 2], nt); } });
const q = new PQ(21);
console.log(q.a, q instanceof PQ);
const r = Reflect.construct(Q, [7], R);
console.log(r.a, r instanceof Q, r instanceof R);
const fnProxy = new Proxy(function add(a, b) { return a + b; }, {
  apply(t, thisArg, args) { return Reflect.apply(t, thisArg, args) * 10; },
});
console.log(fnProxy(1, 2), fnProxy.call(null, 3, 4), fnProxy.apply(null, [5, 6]));
console.log(Reflect.construct(Date, []).getTime instanceof Function);
"##,
    ),
    (
        "d0-q13-proxy-set-define-delete",
        r##"const log = [];
const t = { a: 1 };
const p = new Proxy(t, {
  set(t, k, v, r) { log.push("set:" + k + "=" + v + ":" + (r === p)); return Reflect.set(t, k, v, r); },
  defineProperty(t, k, d) { log.push("def:" + String(k)); return Reflect.defineProperty(t, k, d); },
  deleteProperty(t, k) { log.push("del:" + String(k)); return Reflect.deleteProperty(t, k); },
  has(t, k) { log.push("has:" + String(k)); return Reflect.has(t, k); },
});
p.a = 2;
p.b = 3;
console.log(Reflect.defineProperty(p, "c", { value: 4, enumerable: true, configurable: true }));
console.log("d" in p, delete p.b, delete p.nope, p.a, p.c);
console.log(log.join("|"));
console.log(JSON.stringify(t));
const ro = {};
Object.defineProperty(ro, "fixed", { value: 1, writable: false, configurable: false });
const p2 = new Proxy(ro, { set() { return true; }, defineProperty() { return true; }, deleteProperty() { return true; } });
try { p2.fixed = 2; } catch (e) { console.log("set-fixed", e.name); }
try { Object.defineProperty(p2, "fixed", { value: 2 }); } catch (e) { console.log("def-fixed", e.name); }
try { delete p2.fixed; } catch (e) { console.log("del-fixed", e.name); }
console.log(ro.fixed);
const p3 = new Proxy({}, { set(t, k, v) { t[k] = v; this.seen = k; return true; } });
const setter = Object.create(p3);
setter.x = 5;
console.log(setter.x);
"##,
    ),
    (
        "d0-q13-proxy-get-receiver",
        r##"const base = { _v: 1, get v() { return this._v; } };
const child = Object.create(base);
child._v = 42;
console.log(child.v, Reflect.get(base, "v", child), base.v);
const log = [];
const p = new Proxy(base, {
  get(t, k, r) { log.push(k + ":" + (r === p)); return Reflect.get(t, k, r); },
});
console.log(p.v);
console.log(log.join("|"));
const method = {
  Obj: class { constructor() { this.n = 5; } m() { return this.n; } },
};
const inst = new method.Obj();
const wrapped = new Proxy(inst, { get(t, k, r) { if (k === "m") return function () { return Reflect.get(t, k, r).call(this) * 2; }; return t[k]; } });
console.log(wrapped.m());
const getterTarget = { get x() { return this.mark; }, mark: "t" };
const receiver = { mark: "r" };
const gp = new Proxy(getterTarget, { get(t, k, r) { return Reflect.get(t, k, receiver); } });
console.log(gp.x);
console.log(Reflect.get({ a: 1 }, "a"), Reflect.get([10, 20], 1));
"##,
    ),
    (
        "d0-q13-proxy-prototype-invariants",
        r##"const proto = { p: 1 };
const t = Object.create(proto);
t.a = 1;
const log = [];
const p = new Proxy(t, {
  getPrototypeOf(x) { log.push("gpo"); return Reflect.getPrototypeOf(x); },
  setPrototypeOf(x, v) { log.push("spo"); return Reflect.setPrototypeOf(x, v); },
  isExtensible(x) { log.push("ext"); return Reflect.isExtensible(x); },
  preventExtensions(x) { log.push("pext"); Object.preventExtensions(x); return true; },
});
console.log(Object.getPrototypeOf(p) === proto, p instanceof Object);
console.log(Reflect.setPrototypeOf(p, null), Object.getPrototypeOf(p));
console.log(Reflect.isExtensible(p), Reflect.preventExtensions(p), Reflect.isExtensible(p));
console.log(log.join("|"));
class Has { static [Symbol.hasInstance](v) { return v === 1 || v === 2; } }
console.log(1 instanceof Has, 3 instanceof Has, {} instanceof Has);
const hp = new Proxy(function () {}, { get(t, k) { if (k === Symbol.hasInstance) return (v) => v === "yes"; return t[k]; } });
console.log("yes" instanceof hp, "no" instanceof hp);
try { Object.getPrototypeOf(new Proxy(Object.preventExtensions({}), { getPrototypeOf() { return {}; } })); } catch (e) { console.log("invariant", e.name); }
const p2 = new Proxy({}, { getPrototypeOf() { return Array.prototype; } });
console.log(Object.getPrototypeOf(p2) === Array.prototype);
"##,
    ),
    (
        "d0-q13-reflect-api",
        r##"const o = { a: 1 };
console.log(Reflect.has(o, "a"), Reflect.has(o, "b"), Reflect.has([1], "0"), Reflect.has([1], 0));
console.log(Reflect.ownKeys({ b: 1, 2: 2, [Symbol.iterator]: 3, a: 4, 1: 5 }).map(String).join(","));
console.log(Reflect.deleteProperty({ a: 1 }, "a"), Reflect.deleteProperty(Object.freeze({ a: 1 }), "a"));
console.log(Reflect.getOwnPropertyDescriptor(o, "a").writable, Reflect.getOwnPropertyDescriptor(o, "z"));
const d = Reflect.defineProperty({}, "x", { value: 9, writable: false, configurable: true, enumerable: true });
console.log(d, Reflect.defineProperty(Object.freeze({}), "y", { value: 1 }));
const proto = { inherited: 1 };
const obj = Object.create(proto);
console.log(Reflect.has(obj, "inherited"), Reflect.get(obj, "inherited"));
const ro = Object.defineProperty({}, "x", { value: 1, writable: false });
console.log(Reflect.set(ro, "x", 2), Reflect.set(ro, "y", 3), Reflect.set(ro, "x", 2, { x: 0 }));
console.log(Reflect.apply(Math.max, null, [1, 5, 3]), Reflect.apply(String, null, [42]));
console.log(Reflect.construct(Array, [1, 2, 3]).join(","));
const keys = Reflect.ownKeys(o);
console.log(keys.length, keys[0]);
console.log(typeof Reflect, Object.getOwnPropertyNames(Reflect).sort().join(","));
"##,
    ),
    (
        "d0-q13-typedarray-subarray-overlap",
        r##"const ab = new ArrayBuffer(16);
const u8 = new Uint8Array(ab);
console.log(u8.length, u8.byteLength, u8.byteOffset, u8.buffer === ab);
u8.set([1, 2, 3, 4, 5]);
const sub = u8.subarray(1, 4);
console.log(sub.join(","), sub.byteOffset, sub.byteLength, sub.buffer === ab);
sub[0] = 20;
console.log(u8.join(","));
console.log(u8.slice(1, 3).join(","), u8.slice(2).join(","), u8.slice(-2).join(","));
const overlap = new Uint8Array([1, 2, 3, 4, 5]);
overlap.set(overlap.subarray(0, 3), 1);
console.log(overlap.join(","));
const overlap2 = new Uint8Array([1, 2, 3, 4, 5]);
overlap2.set(overlap2.subarray(2), 0);
console.log(overlap2.join(","));
const i32 = new Int32Array(ab, 4, 2);
console.log(i32.length, i32.byteOffset, i32.byteLength, i32.join(","));
const mapped = new Uint8Array([1, 2, 3]).map((x) => x * 2);
console.log(mapped.constructor.name, mapped.join(","));
const i16 = new Int16Array([1, 2, 3, 4, 5]);
console.log(i16.filter((x) => x % 2).join(","), i16.filter((x) => x > 1).constructor.name);
try { new Uint8Array(ab, 8, 10); } catch (e) { console.log("range", e.name); }
try { new Int32Array(ab, 1); } catch (e) { console.log("align", e.name); }
console.log(new Uint8Array(ab, 3).length, new Uint8Array(new ArrayBuffer(4), 4).length);
"##,
    ),
    (
        "d0-q13-typedarray-float-rounding",
        r##"console.log(new Uint8ClampedArray([-5, 300, 1.5, 2.5, 127.5, 128.5, NaN]).join(","));
console.log(new Int8Array([127, 128, 255, 256, -129, 1.9, -1.9]).join(","));
console.log(new Uint8Array([-1, 256, 257, 1.5]).join(","));
console.log(new Int16Array([32767, 32768, 65536, -32769]).join(","));
console.log(new Uint32Array([-1, 4294967296, 1.5]).join(","));
console.log(new Float32Array([1.1, 0.1, 1 / 3]).join(","));
console.log(new Float32Array([NaN, Infinity, -Infinity, -0]).join(","), Object.is(new Float32Array([-0])[0], -0));
console.log(new Float16Array([1.1, 65504, 65520, 1e10, 5.960464477539063e-8, -0]).join(","));
console.log(new BigInt64Array([1n, -1n, 2n ** 63n, 2n ** 64n + 3n]).join(","));
console.log(new BigUint64Array([-1n, 2n ** 64n + 5n]).join(","));
console.log(new Uint8Array([0.5, 1.5, 2.5]).join(","));
console.log(new Int32Array([2147483648, -2147483649]).join(","));
console.log(Float64Array.from([1.5, "2.5", true, null, undefined]).join(","));
"##,
    ),
    (
        "d0-q13-typedarray-hof-thisarg",
        r##"const ta = new Int32Array([5, 1, 4, 2, 3]);
const ctx = { label: "ctx", mul: 2 };
console.log(ta.map(function (x) { return x * this.mul; }, ctx).join(","));
console.log(ta.filter(function (x) { return x > this.mul; }, ctx).join(","));
const seen = [];
ta.forEach(function (x, i, arr) { seen.push(this.label + i + ":" + (arr === ta)); }, ctx);
console.log(seen.join(","));
console.log(ta.find(function (x) { return x === this.mul; }, ctx), ta.findIndex(function (x) { return x > this.mul; }, ctx));
console.log(ta.some(function (x) { return x === this.mul; }, ctx), ta.every(function (x) { return x < this.mul; }, ctx));
console.log(ta.reduce((a, b) => a + b, 0), ta.reduceRight((a, b) => a - b, 10));
console.log(ta.at(0), ta.at(-1), ta.at(10), ta.at(-10));
console.log(ta.includes(4), ta.includes(4, 3), ta.indexOf(2), ta.lastIndexOf(2));
console.log(ta.join("-"), ta.join(), ta.join(undefined));
"##,
    ),
    (
        "d0-q13-typedarray-indexing-keys",
        r##"const u = new Uint8Array([10, 20, 30]);
console.log(u[0], u["1"], u[3], u[-1], u["-1"], u["01"]);
u[1] = 99;
u["2"] = 300;
u[5] = 7;
console.log(u.join(","), u.length, JSON.stringify(Object.keys(u)));
const keys = [];
for (const k in u) keys.push(k);
console.log(keys.join(","));
console.log(0 in u, 2 in u, 3 in u, "0" in u, "length" in u, "x" in u);
console.log(Reflect.deleteProperty(u, 0), Object.prototype.hasOwnProperty.call(u, 1));
u.extra = 5;
console.log(u.extra, delete u.extra, u.extra === undefined);
console.log(u.hasOwnProperty(0), u.hasOwnProperty("length"));
const it = u.values();
u[0] = 77;
console.log(it.next().value);
console.log(Object.prototype.toString.call(u), Object.getPrototypeOf(u) === Uint8Array.prototype);
console.log(u.length, Object.getOwnPropertyDescriptor(u, "0"));
const a = new Int16Array(3);
console.log(a.join(","), a.fill(7, 1).join(","), a.fill(9).join(","));
console.log(new Uint8Array(2).copyWithin(0, 1, 2).join(","), new Uint8Array([1,2,3,4,5]).copyWithin(1, 0, 3).join(","));
"##,
    ),
    (
        "d0-q13-dataview-endian",
        r##"const ab = new ArrayBuffer(16);
const dv = new DataView(ab);
dv.setInt16(0, 0x1234, false);
dv.setInt16(2, 0x1234, true);
console.log(new Uint8Array(ab.slice(0, 4)).join(","), dv.getInt16(0, false), dv.getUint16(2, true));
dv.setUint32(4, 0xdeadbeef, true);
console.log(dv.getUint32(4), dv.getUint32(4, false), dv.getInt32(4, true));
dv.setFloat32(8, 1.5, true);
console.log(dv.getFloat32(8, true), dv.getFloat32(8, false));
dv.setFloat16(12, 0.5);
console.log(dv.getFloat16(12), dv.getFloat16(12, true));
dv.setBigInt64(0, -2n, true);
console.log(dv.getBigInt64(0, true), dv.getBigUint64(0, true));
try { dv.getInt32(14); } catch (e) { console.log("range", e.name); }
try { dv.setUint8(-1, 1); } catch (e) { console.log("neg", e.name); }
console.log(dv.byteLength, dv.byteOffset, dv.buffer === ab);
const dv2 = new DataView(ab, 4, 8);
console.log(dv2.byteLength, dv2.getUint32(0));
console.log(DataView.prototype.getInt8.call(new DataView(new ArrayBuffer(2)), 0));
try { new DataView(ab, 20); } catch (e) { console.log("ctor", e.name); }
"##,
    ),
    (
        "d0-q13-regexp-named-groups-replace",
        r##"const re = /(?<yr>\d{4})-(?<mo>\d{2})-(?<d>\d{2})/;
const m = "2026-12-25".match(re);
console.log(m.groups.yr, m.groups.mo, m.groups.d, Object.getPrototypeOf(m.groups) === null);
console.log(JSON.stringify(m.indices ? m.indices.groups : "no-d"));
console.log("2026-12-25".replace(re, "$<d>/$<mo>/$<yr>"));
console.log("2026-12-25".replace(re, (all, ...rest) => { const g = rest[rest.length - 1]; return g.mo + "-" + g.yr; }));
const dup = /(?<x>a)|(?<x>b)/;
console.log(dup.exec("a").groups.x, dup.exec("b").groups.x, dup.exec("c"));
const back = /(?<q>['"]).*?\k<q>/;
console.log(back.exec(`say "hi" ok`)[0], back.exec("say 'hi' no")[0]);
console.log("a1b2".replace(/(?<l>[a-z])(?<n>\d)/g, "$<n>$<l>"));
const named = "x=41".replace(/(?<k>\w+)=(?<v>\d+)/, "$<k>:$<v>!");
console.log(named);
"##,
    ),
    (
        "d0-q13-regexp-lookbehind-indices",
        r##"const re = /(?<=a)b/;
console.log("ab".match(re)[0], re.exec("cb"));
console.log("abcb".replace(/(?<=a)b|(?<=c)b/g, "X"));
const capture = /(?<=(\d+))px/;
console.log("123px 45px".match(capture)[0], capture.exec("123px")[1]);
const looka = /(?=(\d{3}))\d/g;
console.log([..."1234567".matchAll(looka)].map((m) => m.index + ":" + m[1]).join(","));
const d = /(?<w>[a-z]+)/gd;
const dm = d.exec("ab cd");
console.log(dm.index, JSON.stringify(dm.indices[0]), JSON.stringify(dm.indices.groups.w), d.lastIndex);
const dm2 = d.exec("ab cd");
console.log(dm2.index, JSON.stringify(dm2.indices[0]), d.lastIndex);
const g = /\d+/g;
console.log("a1b22c333".match(g).join("|"), JSON.stringify("a1b22c333".match(/\d+/)));
const sticky = /x/y;
sticky.lastIndex = 1;
console.log(sticky.test("ax"), sticky.lastIndex, sticky.test("ax"), sticky.lastIndex);
const neg = /(?<!a)b/g;
console.log("ab cb db ab".replace(neg, "!"));
const quant = /(?<=(a+))b/.exec("aaab");
console.log(quant[1], quant.index);
"##,
    ),
    (
        "d0-q13-regexp-unicode-props-sets",
        r##"console.log(/\p{Script=Greek}+/u.exec("abc αβγ def")[0]);
console.log(/\p{Script=Latin}/u.test("é"), /\P{ASCII}/u.test("é"), /\P{ASCII}/u.test("abc"));
console.log(/\p{Emoji_Presentation}/u.test("😀"), /\p{Extended_Pictographic}/u.test("©"));
console.log(/\p{Letter}/u.exec("42hi")[0], /\p{Decimal_Number}+/u.exec("ab123")[0]);
const v = /[\p{ASCII}&&\p{Letter}]/v;
console.log(v.test("a"), v.test("A"), v.test("1"), v.test("é"));
const v2 = /[\p{Script=Greek}--\p{Lowercase}]/v;
console.log("αβΓ".replace(v2, "*"));
const v3 = /[\q{ab|cd}]/v;
console.log("xabzcd".match(v3)[0], "xabzcd".replace(new RegExp("[\\q{ab|cd}]", "gv"), "!"));
console.log(/ß/i.test("SS"), /\u{1F600}/u.test("😀"));
const ci = /\p{Lowercase}/iu;
console.log(ci.test("A"), ci.test("a"));
console.log("[a-z]".repeat(1), new RegExp("\\p{Lu}+", "gu").exec("abcDEF")[0]);
"##,
    ),
    (
        "d0-q13-regexp-protocol",
        r##"const re = /(\d+)-(\d+)/g;
let m;
const out = [];
while ((m = re.exec("1-2 3-4")) !== null) out.push(m[1] + "+" + m[2] + "@" + re.lastIndex);
console.log(out.join(","), re.lastIndex);
const custom = { [Symbol.match](s) { return "match:" + s; } };
console.log("hi".match(custom));
const splitter = { [Symbol.split](s, limit) { return ["X", s.length, limit]; } };
console.log(JSON.stringify("abcd".split(splitter, 2)));
const replacer = { [Symbol.replace](s, r) { return s + "|" + r; } };
console.log("ab".replace(replacer, "R"));
const searcher = { [Symbol.search]() { return 42; } };
console.log("ab".search(searcher));
const splitRe = /([,\s]+)/;
console.log(JSON.stringify("a, b  c".split(splitRe)));
console.log(JSON.stringify("".split(/(?:)/)), JSON.stringify("abc".split(/(?:)/, 2)));
console.log(JSON.stringify("a1b2".split(/(\d)/)));
console.log("aAbB".replace(/a/gi, (c) => c.toUpperCase()));
console.log(/a/.test(Symbol ? "a" : ""), "Aa".match(/a/i)[0]);
"##,
    ),
    (
        "d0-q13-regexp-source-flags",
        r##"const re = /a\/b[c]\/d/gimsuy;
console.log(re.source, re.flags, String(re), re.toString(), re.global, re.ignoreCase, re.unicode);
console.log(new RegExp(re).source, new RegExp(re) === re, new RegExp(re).flags);
console.log(new RegExp("a", "g").flags, new RegExp("a", "dgimsuy").flags, new RegExp("a", "v").unicodeSets);
console.log(new RegExp("x", "u").unicode, new RegExp("x", "y").sticky);
try { new RegExp("("); } catch (e) { console.log(e.name, e instanceof SyntaxError); }
try { new RegExp("a", "gg"); } catch (e) { console.log("dupflag", e.name); }
try { new RegExp("a", "z"); } catch (e) { console.log("badflag", e.name); }
const dyn = new RegExp("\\d+", "g");
console.log(dyn.exec("ab12")[0], dyn.lastIndex);
dyn.lastIndex = 0;
console.log(dyn.exec("ab12").index, dyn.lastIndex);
console.log(RegExp("a+b").test("aaab"));
const slash = new RegExp("/");
console.log(slash.source, slash.test("/"), /[/]/.source);
console.log(/\n/.source, /\t/.source, /\ud800/.test("\ud800"));
console.log(/a/d.hasIndices, /a/ms.ignoreCase, /a/i.unicodeSets);
"##,
    ),
    (
        "d0-q13-rich-emitter",
        r##"class Emitter {
  #listeners = new Map();
  on(type, fn) {
    if (!this.#listeners.has(type)) this.#listeners.set(type, []);
    this.#listeners.get(type).push(fn);
    return () => this.off(type, fn);
  }
  off(type, fn) {
    const arr = this.#listeners.get(type) || [];
    const i = arr.indexOf(fn);
    if (i >= 0) arr.splice(i, 1);
  }
  *emit(type, ...args) {
    const arr = this.#listeners.get(type) || [];
    for (const fn of [...arr]) yield fn(...args);
  }
  count(type) { return (this.#listeners.get(type) || []).length; }
  [Symbol.iterator]() { return this.#listeners.keys(); }
}
const em = new Emitter();
const log = [];
const un = em.on('x', (v) => log.push('a' + v));
em.on('x', (v) => log.push('b' + v));
em.on('y', () => log.push('y'));
const results = [...em.emit('x', 1)].join(',');
console.log(results, log.join(','));
un();
em.emit('x', 2).forEach ? null : null;
console.log([...em.emit('x', 2)].join(','), [...em].join(','), em.count('x'));
const proxyTarget = { tag: 'T' };
const p = new Proxy(proxyTarget, {
  get(t, k, r) { return typeof t[k] === 'function' ? t[k].bind(t) : Reflect.get(t, k, r); },
});
console.log(p.tag);
const m = new Map([['a', 1], ['b', 2]]);
const em2 = new Emitter();
em2.on('z', () => { m.delete('a'); m.set('c', 3); });
for (const x of em2.emit('z')) {}
console.log(JSON.stringify([...m.entries()]));
"##,
    ),
    (
        "d0-q13-rich-lru",
        r##"class LRU {
  #cap;
  #map = new Map();
  static #instances = 0;
  constructor(cap) { this.#cap = cap; LRU.#instances++; }
  static get instances() { return LRU.#instances; }
  get(key) {
    if (!this.#map.has(key)) return undefined;
    const v = this.#map.get(key);
    this.#map.delete(key);
    this.#map.set(key, v);
    return v;
  }
  set(key, value) {
    if (this.#map.has(key)) this.#map.delete(key);
    this.#map.set(key, value);
    if (this.#map.size > this.#cap) this.#map.delete(this.#map.keys().next().value);
    return this;
  }
  *entries() { for (const [k, v] of this.#map) yield [k, v]; }
  snapshot() { return new Uint8Array([...this.#map.values()]); }
  toJSON() { return [...this.entries()]; }
}
const c = new LRU(3);
c.set('a', 1).set('b', 2).set('c', 3);
c.get('a');
c.set('d', 4);
console.log([...c.entries()].map((e) => e[0] + e[1]).join(','));
console.log(JSON.stringify(c));
console.log([...c.snapshot()].join(','), LRU.instances);
const round = JSON.parse(JSON.stringify(c), (k, v) => v);
console.log(round.length, round[0].join(':'));
console.log(c.snapshot().toString());
"##,
    ),
    (
        "d0-q13-rich-matrix",
        r##"const sym = Symbol('id');
class Matrix {
  #rows; #cols;
  constructor(rows, cols, fill = 0) {
    this.#rows = rows; this.#cols = cols;
    this.data = new Float64Array(rows * cols).fill(fill);
    this[sym] = rows + 'x' + cols;
  }
  static identity(n) { const m = new Matrix(n, n); for (let i = 0; i < n; i++) m.set(i, i, 1); return m; }
  get(r, c) { return this.data[r * this.#cols + c]; }
  set(r, c, v) { this.data[r * this.#cols + c] = v; return this; }
  *rows() { for (let r = 0; r < this.#rows; r++) yield this.row(r); }
  row(r) { return this.data.subarray(r * this.#cols, (r + 1) * this.#cols); }
  map(fn) { const out = new Matrix(this.#rows, this.#cols); this.data.forEach((v, i) => { out.data[i] = fn(v, i); }); return out; }
  toString() { return [...this.rows()].map((r) => [...r].map((v) => Number(v.toFixed(2))).join(' ')).join(' / '); }
}
const m = Matrix.identity(3);
m.set(0, 2, 5).set(2, 0, -1);
console.log(m.toString(), m[sym], Object.keys(m).join(','));
const doubled = m.map((v) => v * 2);
console.log(doubled.toString(), doubled.data.join(','));
function* dot(a, b) {
  for (let r = 0; r < 3; r++) yield a.row(r).reduce((s, v, i) => s + v * b.get(i, r), 0);
}
console.log([...dot(m, m)].join(','));
const wrapped = new Proxy(m, { get(t, k) { const v = t[k]; return typeof v === 'function' ? (...a) => v.apply(t, a) : v; } });
console.log(wrapped.get(0, 2), wrapped.row(1).length);
console.log([...m.rows()].map((r) => r.length).join(','));
"##,
    ),
    (
        "d0-q13-rich-parser",
        r##"const tokenRe = /(?<kind>[a-z]+)|(?<num>\d+)|(?<op>[+*])|(?<ws>\s+)/gy;
function tokenize(src) {
  tokenRe.lastIndex = 0;
  const out = [];
  let m;
  while ((m = tokenRe.exec(src)) !== null) {
    if (m.groups.ws) continue;
    out.push(m.groups.num ? { t: 'num', v: Number(m.groups.num) } : m.groups.op ? { t: 'op', v: m.groups.op } : { t: 'id', v: m.groups.kind });
  }
  return out;
}
const tokens = tokenize('12 + ab * 3');
console.log(tokens.map((t) => t.t + ':' + t.v).join('|'));
const cfg = JSON.parse('{"vars":{"ab":4},"scale":2,"ops":["+","*"]}');
console.log(cfg.vars.ab, cfg.ops.join(''));
class Evaluator {
  #vars;
  constructor(vars, scale) { this.#vars = vars; this.scale = scale; }
  eval(tokens) {
    let acc = this.value(tokens[0]);
    for (let i = 1; i < tokens.length; i += 2) {
      const op = tokens[i].v, rhs = this.value(tokens[i + 1]);
      acc = op === '+' ? acc + rhs : acc * rhs;
    }
    return acc;
  }
  value(tok) { return tok.t === 'num' ? tok.v : (this.#vars[tok.v] === undefined ? 0 : this.#vars[tok.v]); }
}
const e = new Evaluator(cfg.vars, cfg.scale);
console.log(e.eval(tokens));
console.log(tokens.map((t) => JSON.stringify(t)).join(','));
console.log('ab=4+'.replace(/(?<k>[a-z]+)=(?<v>\d+)/, '$<k>->$<v>'));
const seen = [];
for (const m of 'a1 b22 c333'.matchAll(/(?<l>[a-z])(?<d>\d+)/g)) seen.push(m.groups.l + m.groups.d + '@' + m.index);
console.log(seen.join(','));
"##,
    ),
    (
        "d0-q13-rich-task-queue",
        r##"const order = [];
async function delay(v, ticks = 1) {
  for (let i = 0; i < ticks; i++) await Promise.resolve();
  return v;
}
async function* produce(n) {
  for (let i = 0; i < n; i++) {
    await delay(i);
    yield i * 2;
  }
}
const collected = [];
const consumer = (async () => {
  for await (const v of produce(3)) {
    collected.push(v);
    order.push('c' + v);
  }
})();
Promise.allSettled([delay('a', 2), delay('b', 1), Promise.reject('bad')]).then((rs) => {
  order.push('settled:' + rs.map((r) => r.status[0] + (r.status === "fulfilled" ? r.value : r.reason)).join(','));
});
Promise.race([delay('fast', 1), delay('slow', 3)]).then((v) => order.push('race:' + v));
Iterator.from([1, 2, 3, 4]).map((x) => x * 10).filter((x) => x > 10).take(2).forEach((x) => order.push('it:' + x));
(async () => {
  await consumer;
  order.push('done:' + collected.join(','));
  console.log(order.join('|'));
})();
order.push('sync');
console.log('start');
"##,
    ),
    (
        "d0-q15-branded-primitive-methods",
        r##"function show(label, thunk) { try { console.log(label + ':' + String(thunk())); } catch (e) { console.log(label + ':THROW:' + e.name); } }
const num = new Number(7);
const str = new String('ab');
const bool = new Boolean(true);
const sym = Object(Symbol('s'));
show('numVO', () => Number.prototype.valueOf.call(num));
show('numTS', () => Number.prototype.toString.call(num));
show('numTS16', () => Number.prototype.toString.call(255, 16));
show('strVO', () => String.prototype.valueOf.call(str));
show('strTS', () => String.prototype.toString.call(str));
show('boolVO', () => Boolean.prototype.valueOf.call(bool));
show('boolTS', () => Boolean.prototype.toString.call(bool));
show('primNumVO', () => Number.prototype.valueOf.call(5));
show('primStrTS', () => String.prototype.toString.call('z'));
show('primBoolVO', () => Boolean.prototype.valueOf.call(false));
show('symVO', () => Symbol.prototype.valueOf.call(sym));
show('bigVO', () => BigInt.prototype.valueOf.call(Object(9n)));
show('bigTS', () => BigInt.prototype.toString.call(255n, 16));
show('strVO-num', () => String.prototype.valueOf.call(num));
show('strVO-bool', () => String.prototype.valueOf.call(bool));
show('strVO-sym', () => String.prototype.valueOf.call(sym));
show('numVO-str', () => Number.prototype.valueOf.call(str));
show('numTS-str', () => Number.prototype.toString.call(str));
show('numTS-bool', () => Number.prototype.toString.call(bool, 16));
show('boolVO-num', () => Boolean.prototype.valueOf.call(num));
show('strTS-num', () => String.prototype.toString.call(num));
show('boolTS-str', () => Boolean.prototype.toString.call(str));
show('symVO-num', () => Symbol.prototype.valueOf.call(num));
show('symVO-big', () => Symbol.prototype.valueOf.call(1n));
show('bigVO-sym', () => BigInt.prototype.valueOf.call(Symbol('x')));
show('symTS-num', () => Symbol.prototype.toString.call(num));
show('identNum', () => (5).toString === Number.prototype.toString);
show('identStr', () => 'x'.toString === String.prototype.toString);
show('identBool', () => true.toString === Boolean.prototype.toString);
show('nameTS', () => Number.prototype.toString.name + ':' + Number.prototype.toString.length);
"##,
    ),
    (
        "d0-q15-date-proto-first-class",
        r##"function show(label, thunk) { try { console.log(label + ':' + String(thunk())); } catch (e) { console.log(label + ':THROW:' + e.name); } }
console.log(typeof Date.prototype.getDay);
console.log('getDay' in Date.prototype);
console.log(Object.prototype.hasOwnProperty.call(Date.prototype, 'getDay'));
console.log(Date.prototype.getDay.call(new Date(86400000)));
console.log(Date.prototype.getFullYear.call(new Date(0)));
const desc = Object.getOwnPropertyDescriptor(Date.prototype, 'getDay');
console.log(typeof desc.value, desc.writable, desc.configurable);
show('nondate', () => Date.prototype.getDay.call({}));
show('number', () => Date.prototype.getTime.call(0));
show('protofake', () => Date.prototype.getDay.call(Object.create(Date.prototype)));
show('string', () => Date.prototype.getUTCFullYear.call('2020'));
console.log(Date.prototype.getTime.call(new Date(1234)));
console.log(typeof Date.prototype.toISOString);
console.log(Date.prototype.getDay.name + ':' + Date.prototype.getDay.length);
"##,
    ),
    (
        "d0-q15-typedarray-tostringtag",
        r##"function show(label, thunk) { try { console.log(label + ':' + String(thunk())); } catch (e) { console.log(label + ':THROW:' + e.name); } }
const u8 = new Uint8Array(2);
const f64 = new Float64Array(1);
const buf = Buffer.from('a');
const taProto = Object.getPrototypeOf(Object.getPrototypeOf(u8));
const desc = Object.getOwnPropertyDescriptor(taProto, Symbol.toStringTag);
console.log(typeof desc.get, desc.set, desc.configurable);
console.log(Symbol.toStringTag in u8, u8[Symbol.toStringTag], f64[Symbol.toStringTag], buf[Symbol.toStringTag]);
console.log(desc.get.call(u8), desc.get.call(f64), desc.get.call(buf));
show('generic', () => desc.get.call({}));
show('number', () => desc.get.call(5));
show('non-typed', () => desc.get.call(new ArrayBuffer(8)));
console.log(Object.prototype.toString.call(u8), Object.prototype.toString.call(buf));
console.log(desc.get.name);
"##,
    ),
    (
        "d0-q15-map-set-live-iterators",
        r##"const m = new Map([['a', 1], ['b', 2], ['c', 3]]);
const it = m.keys();
console.log(it.next().value);
m.delete('a');
m.set('d', 4);
console.log(JSON.stringify([it.next(), it.next(), it.next(), it.next()]));
const m2 = new Map([['x', 1]]);
const it2 = m2.keys();
console.log(JSON.stringify([it2.next(), it2.next()]));
m2.set('y', 2);
console.log(JSON.stringify(it2.next()));
const m3 = new Map([['a', 1], ['b', 2]]);
const it3 = m3.entries();
it3.next();
m3.clear();
m3.set('z', 9);
console.log(JSON.stringify([it3.next(), it3.next()]));
const m4 = new Map([['a', 1], ['b', 2]]);
const it4 = m4.values();
it4.next();
m4.delete('b');
m4.set('b', 20);
m4.set('c', 3);
console.log(JSON.stringify([it4.next(), it4.next(), it4.next()]));
const s = new Set([1, 2, 3]);
const si = s.values();
console.log(si.next().value);
s.delete(1);
s.add(4);
console.log(JSON.stringify([si.next(), si.next(), si.next()]));
const s2 = new Set([1]);
const si2 = s2.entries();
console.log(JSON.stringify(si2.next().value));
s2.add(2);
console.log(JSON.stringify([si2.next(), si2.next(), si2.next()]));
const live = new Map([['k', 1]]);
const spread = [...live.keys()];
live.set('after', 2);
console.log(spread.join(','), [...live.keys()].join(','));
const from = Array.from(new Map([[1, 'a'], [2, 'b']]).values());
console.log(from.join(','));
"##,
    ),
    (
        "d0-do-while-break-continue",
        "let i = 0, seen = [];\ndo { i++; if (i === 2) continue; if (i === 5) break; seen.push(i); } while (i < 10);\nconsole.log(seen.join(\",\"));\n",
    ),
    (
        "d0-for-of-assignment-target",
        "const seen = [];\nlet key = \"init\";\nfor (key of new Map([[\"a\", 1], [\"b\", 2]]).keys()) seen.push(key);\nconsole.log(seen.join(\",\"), key);\n",
    ),
    (
        "d0-subclass-builtin-array-map-set",
        r##"class A extends Array {
  constructor(...a) { super(...a); this.tag = "A"; }
  sum() { return this.reduce((x, y) => x + y, 0); }
}
const a = new A(1, 2, 3);
console.log(a instanceof A, a instanceof Array, Array.isArray(a), a.length, a.sum(), a.tag, Object.keys(a).join(","));
a.push(4);
console.log(a.length, a.join(","));
class B extends A {}
const b = new B(4, 5);
console.log(b instanceof B, b instanceof A, b instanceof Array, b.sum(), b.tag);
class M extends Map {
  get total() { return [...this.values()].reduce((x, y) => x + y, 0); }
}
const m = new M([["a", 1], ["b", 2]]);
console.log(m instanceof M, m instanceof Map, m.size, m.get("a"), m.total);
m.set("c", 3);
console.log(m.size, m.total, [...m.keys()].join(","));
class S extends Set {}
const s = new S([1, 2, 2, 3]);
console.log(s instanceof S, s instanceof Set, s.size, s.has(2), [...s].join(","));
console.log(Object.prototype.toString.call(a), Object.prototype.toString.call(m), Object.prototype.toString.call(s));
console.log(Reflect.construct(Array, [1, 2], A) instanceof A, Array.isArray(Reflect.construct(Array, [1, 2], A)));
"##,
    ),
    (
        "d0-subclass-builtin-date-weak-regexp-string-error",
        r##"class D extends Date {}
const d = new D(0);
console.log(d instanceof D, d instanceof Date, d.getTime(), typeof d.toISOString, Object.getPrototypeOf(d) === D.prototype);
class W extends WeakMap {}
const k = {};
const w = new W([[k, 5]]);
console.log(w instanceof W, w instanceof WeakMap, w.get(k));
class WS extends WeakSet {}
const ws = new WS([k]);
console.log(ws instanceof WS, ws instanceof WeakSet, ws.has(k));
class R extends RegExp {}
const r = new R("a+", "g");
console.log(r instanceof R, r instanceof RegExp, r.source, r.flags, r.test("caa"));
class Str extends String {}
const st = new Str("ab");
console.log(st instanceof Str, st instanceof String, st.length, st[1], st.valueOf());
class E extends TypeError { constructor(m) { super(m); this.name = "E"; } }
const e = new E("bad");
console.log(e instanceof E, e instanceof TypeError, e instanceof Error, e.name, e.message);
"##,
    ),
    (
        "d0-promise-subclass-species-basic",
        r##"class MyPromise extends Promise {}
const p = new MyPromise((r) => r(5));
console.log(p instanceof MyPromise, p instanceof Promise, Object.getPrototypeOf(p) === MyPromise.prototype);
console.log(Promise[Symbol.species] === Promise, MyPromise[Symbol.species] === MyPromise);
const t = p.then((v) => { console.log("then", v); return v + 1; });
const c = p.catch((e) => e);
const f = p.finally(() => {});
console.log(t instanceof MyPromise, c instanceof MyPromise, f instanceof MyPromise);
console.log(t instanceof Promise, Object.getPrototypeOf(t) === MyPromise.prototype);
t.then((v) => console.log("chained", v));
Promise.resolve(1).then((v) => console.log("base", v));
"##,
    ),
    (
        "d0-promise-species-override",
        r##"class Plain extends Promise {
  static get [Symbol.species]() { return Promise; }
}
const pl = new Plain((r) => r(1));
const pt = pl.then((v) => v);
console.log("plain", pt instanceof Plain, pt instanceof Promise);
class Basic extends Promise {}
class Ret extends Promise {
  static get [Symbol.species]() { return Basic; }
}
const rp = new Ret((r) => r(2));
const rt = rp.then((v) => v);
console.log("ret", rt instanceof Ret, rt instanceof Basic);
rt.then((v) => console.log("value", v));
class Bad extends Promise {}
Object.defineProperty(Bad, Symbol.species, { value: 42 });
try { new Bad((r) => r(1)).then((v) => v); } catch (e) { console.log("bad species", e.name); }
"##,
    ),
    (
        "d0-promise-subclass-statics",
        r##"class Basic extends Promise {}
Basic.resolve(4).then((v) => console.log("resolve", v, Basic.resolve(4) instanceof Basic));
console.log("resolve type", Basic.resolve(4) instanceof Basic, Promise.resolve(4) instanceof Basic);
console.log("all type", Basic.all([1]) instanceof Basic, Basic.race([1]) instanceof Basic);
Basic.all([1, Promise.resolve(2)]).then((a) => console.log("all", a.join(","), Array.isArray(a)));
Basic.reject("e").catch((e) => console.log("reject", e));
Basic.allSettled([Promise.reject("x"), 1]).then((r) => console.log("settled", r.map((x) => x.status).join(",")));
Basic.any([Promise.reject(1), Promise.resolve(8)]).then((v) => console.log("any", v));
const { promise: wp, resolve: wr } = Basic.withResolvers();
wr(9);
console.log("wr type", wp instanceof Basic);
wp.then((v) => console.log("wr", v));
Basic.try((a, b) => a + b, 2, 3).then((v) => console.log("try", v, Basic.try(() => 1) instanceof Basic));
"##,
    ),
    (
        "d0-promise-subclass-transform",
        r##"class MyPromise extends Promise {
  constructor(exec) { super((res, rej) => exec((v) => res(v + 100), rej)); }
}
const p = new MyPromise((res) => res(1));
console.log(p instanceof MyPromise);
p.then((v) => { console.log("v", v); return v; }).then((w) => console.log("w", w));
class Basic extends Promise {}
const b = new Basic((r) => r(7));
b.then((v) => console.log("basic", v, v instanceof Basic));
"##,
    ),
    (
        "d0-destructuring-object-rest-defaults",
        "const { a, b: { c = 5 } = {}, ...rest } = { a: 1, b: { c: 3 }, d: 4, e: 5 };\nconsole.log(a, c, Object.keys(rest).join(\",\"));\n",
    ),
    (
        "d0-destructuring-params-defaults",
        "function f({ x = 1, y: [z = 2] = [] } = {}) { return x + z; }\nconsole.log(f(), f({ x: 3, y: [4] }));\n",
    ),
    (
        "d0-destructuring-assignment",
        "let a, b;\n({ a, b = 9 } = { a: 7 });\nconsole.log(a, b);\n",
    ),
    (
        "d0-array-es2024-edges",
        r##"console.log([1, 2, 3].at(-1), [1, 2, 3].at(-4), [].at(0));
console.log([1, [2, [3, [4]]]].flat(2).join(','));
console.log([1, [2, [3]]].flat(Infinity).join(','));
console.log([1, 2, 3].copyWithin(0, 2).join(','), [1, 2, 3, 4, 5].copyWithin(-2, 0, 2).join(','));
console.log([1, 2, 3].with(1, 9).join(','), (() => { try { return [1, 2].with(5, 0); } catch (e) { return e.constructor.name; } })());
console.log([1, 2, 3, 4].toSpliced(1, 2, 'a').join('|'), [1,2,3].toReversed().join(','), [3,1,2].toSorted().join(','));
console.log([1, 2, 3].findLast(x => x < 3), [1, 2, 3].findLastIndex(x => x < 3));
console.log([1, 2, 3, 2].lastIndexOf(2), [1, 2, 3].lastIndexOf(2, -3), [1, 2, 3].lastIndexOf(4));
console.log([, 1].reduce((a, b) => a + b));
console.log([].reduce((a, b) => a + b, 10));
try { [].reduce((a, b) => a + b); } catch (e) { console.log('reduce empty', e.constructor.name); }
const holes = [1, , 3];
console.log(holes.map(x => x * 2).length, holes.filter(() => true).join(','), holes.join('-'), 1 in holes);
console.log(Array.from('abc', (c, i) => c + i).join(','), Array.from({ length: 3 }, () => 7).join(','));
console.log(Array.of(7).join(','), Array(3).length, Array(1, 2).join(','));
"##,
    ),
    (
        "d0-array-sort-splice-holes",
        r##"const a = [10, 2, 1, 20];
console.log(a.sort().join(','));
const b = [3, 1, 2];
console.log(b.sort((x, y) => y - x).join(','), b === b.sort());
const c = [1, 2, 3, 4];
console.log(c.splice(1, 2, 'x', 'y', 'z').join(','), c.join(','));
const d = [1, 2, 3];
console.log(d.splice(-2).join(','), d.join(','), d.splice(0, 0, 9).length, d.join(','));
const e = [1, 2, 3];
console.log(e.unshift(0), e.join(','), e.pop(), e.shift(), e.join(','));
const f = [];
console.log(f.push(1, 2), f.length, f.push(), f.length);
console.log([1, 2, 3].reverse().join(','), [1, 2, 3].toReversed().join(','));
const sparse = [1, , 3];
console.log(sparse.sort().join(','), 1 in sparse, sparse.length);
const mix = [3, undefined, , 1, null];
console.log(mix.sort().map(x => String(x)).join('|'), mix.length, 1 in mix);
"##,
    ),
    (
        "d0-async-await-ordering",
        r##"const log = [];
async function f() { log.push('f1'); await null; log.push('f2'); await { then(r) { log.push('thenable'); r(); } }; log.push('f3'); return 9; }
const p = f();
log.push('after-call');
p.then(v => log.push('resolved ' + v));
Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3'));
(async () => { for (let i = 0; i < 8; i++) await null; console.log(log.join('|')); })();
"##,
    ),
    (
        "d0-async-forawait-close",
        r##"const log = [];
const iterable = {
  [Symbol.asyncIterator]() {
    let i = 0;
    return {
      next() { return Promise.resolve({ value: i++, done: false }); },
      return() { log.push('closed'); return Promise.resolve({ value: undefined, done: true }); }
    };
  }
};
(async () => {
  try { for await (const x of iterable) { log.push('v' + x); if (x === 2) throw new Error('stop'); } }
  catch (e) { log.push('caught ' + e.message); }
  const sync = { [Symbol.iterator]() { let i = 0; return { next() { return { value: i++, done: false }; }, return() { log.push('sync closed'); return { done: true }; } }; } };
  for await (const y of sync) { log.push('s' + y); if (y === 1) break; }
  log.push('end');
  console.log(log.join(','));
})();
"##,
    ),
    (
        "d0-async-forawait-custom",
        r##"const log = [];
const iterable = {
  [Symbol.asyncIterator]() {
    let i = 0;
    return {
      next() { log.push('next' + i); return i < 3 ? Promise.resolve({ value: i++, done: false }) : Promise.resolve({ value: 9, done: true }); },
      return() { log.push('return'); return Promise.resolve({ value: undefined, done: true }); }
    };
  }
};
(async () => {
  for await (const x of iterable) { log.push('body' + x); if (x === 1) break; }
  log.push('done');
  console.log(log.join(','));
})();
"##,
    ),
    (
        "d0-async-generator-order",
        r##"const log = [];
async function* gen() {
  log.push('start');
  yield 1;
  log.push('mid');
  yield 2;
  return 3;
}
const g = gen();
Promise.resolve().then(() => log.push('tick'));
(async () => {
  log.push('call next');
  for await (const v of g) { log.push('got' + v); }
  log.push('done');
  console.log(log.join(','));
})();
"##,
    ),
    (
        "d0-async-microtask-interleave",
        r##"const log = [];
log.push('sync');
Promise.resolve().then(() => log.push('p1'));
queueMicrotask(() => log.push('q1'));
Promise.resolve().then(() => { log.push('p2'); Promise.resolve().then(() => log.push('p3')); });
(async () => { log.push('a1'); await 0; log.push('a2'); await Promise.resolve(); log.push('a3'); })();
Promise.resolve().then(() => log.push('p4'));
log.push('end');
(async () => {
  for (let i = 0; i < 6; i++) await null;
  console.log(log.join(','));
})();
"##,
    ),
    (
        "d0-class-derivation-super",
        r##"class Base { constructor(a) { this.a = a; } greet() { return 'base'; } }
class Mid extends Base { constructor(a) { super(a * 2); this.m = 1; } greet() { return super.greet() + '-mid'; } }
class Leaf extends Mid { constructor() { super(5); } greet() { return super.greet() + '-leaf'; } }
const l = new Leaf();
console.log(l.a, l.m, l.greet(), l instanceof Base, Object.getPrototypeOf(Leaf) === Mid);
class Ret extends Base { constructor() { super(1); return { custom: true }; } }
const r = new Ret();
console.log(r.custom, r instanceof Ret, r.a);
class Throws { constructor() { this.x = 1; } }
try { new (class extends Throws { x = (() => { throw new Error('field'); })(); constructor() { super(); } })(); } catch (e) { console.log('field throw', e.message); }
class NT { constructor() { this.nt = new.target.name; } }
console.log(new NT().nt, new (class SubNT extends NT {})().nt);
class WithSuperExpr extends Base { constructor() { const r = super(9); this.same = r === this; } }
const w = new WithSuperExpr();
console.log(w.a, w.same);
"##,
    ),
    (
        "d0-class-field-own-definition",
        r##"let keys = [];
const key = (n) => (keys.push(n), n);
class C {
  [key('a')] = 1;
  static [key('b')] = 2;
  [key('c')]() { return 3; }
  get [key('d')]() { return 4; }
  [key('e')] = 5;
}
const c = new C();
console.log(c.a, C.b, c.c(), c.d, c.e, keys.length);
class A { get x() { return this._x; } set x(v) { this._x = v * 2; } }
class B extends A { x = 5; }
const b = new B();
console.log(b.x, b._x, Object.getOwnPropertyDescriptor(b, 'x').value);
class Super { set val(v) { this.record = v; } }
class Child extends Super { val = 9; }
const ch = new Child();
console.log(ch.val, ch.record, Object.prototype.hasOwnProperty.call(ch, 'val'));
class Access { static #x = 10; static get x() { return this.#x; } }
console.log(Access.x);
class Exp { static x; }
"##,
    ),
    (
        "d0-class-fields-order",
        r##"const log = [];
class Base { constructor() { log.push('base'); } f = (log.push('base-field'), 1); }
class Derived extends Base {
  a = (log.push('a'), 2);
  b = this.a + (log.push('b'), 3);
  constructor() { super(); log.push('ctor', this.a, this.b); }
  static s = (log.push('static'), 10);
}
const d = new Derived();
console.log(log.join(','), d.a, d.b, Derived.s);
class Counter { n = 0; inc = () => { this.n++; return this.n; }; }
const c = new Counter();
console.log(c.inc(), c.inc(), c.n);
"##,
    ),
    (
        "d0-class-name-inference",
        r##"class Named { m() {} static s() {} get g() { return 1; } }
const n = new Named();
console.log(Named.name, Named.length, typeof Named.prototype.m, Object.getOwnPropertyNames(Named.prototype).join(','));
console.log(n.constructor === Named, Named.prototype.constructor === Named);
class Anon {}
const Expr = class Inner {};
console.log(Anon.name, Expr.name, typeof Inner);
const obj = { C: class {} };
console.log(obj.C.name);
const meth = { m() {} }.m;
console.log(meth.name);
const f = function () {};
console.log((class { static x = 1; }).x);
console.log(Named.toString().startsWith('class Named'), typeof Named.prototype.g);
"##,
    ),
    (
        "d0-class-private-members",
        r##"class Box {
  #v = 1;
  static #count = 0;
  #secret = () => this.#v * 2;
  constructor(v) { this.#v = v; Box.#count++; }
  get #half() { return this.#v / 2; }
  set #half(x) { this.#v = x * 2; }
  static isBox(o) { return #v in o; }
  static count() { return Box.#count; }
  get value() { return this.#v; }
  test() { this.#half = 5; return this.#half; }
  call() { return this.#secret(); }
  #m() { return 'm'; }
  m2() { return this.#m(); }
}
const b = new Box(3);
console.log(Box.isBox(b), Box.isBox({}), Box.count(), b.value, b.test(), b.value, b.call(), b.m2());
class Sub extends Box {}
console.log(Box.isBox(new Sub(1)), Sub.isBox(new Sub(2)));
try { Box.isBox.call(null, {}); } catch (e) { console.log('bad', e.constructor.name); }
class Brand { #x = 1; static hasAny(o) { try { return #x in o; } catch (e) { return 'err'; } } }
console.log(Brand.hasAny(5));
"##,
    ),
    (
        "d0-class-static-blocks-order",
        r##"const log = [];
class A {
  static x = (log.push('x'), 1);
  static { log.push('block1', this.x); this.y = 2; }
  static z = (log.push('z'), this.y + 1);
  static { log.push('block2', this.z); }
}
console.log(log.join(','), A.x, A.y, A.z);
class B { static #priv = 7; static getPriv() { return this.#priv; } static { this.#priv += 1; } }
console.log(B.getPriv());
const E = class Named { static self = Named; };
console.log(E.self === E, E.name);
class F { static m() { return this === F; } }
console.log(F.m(), typeof F.m);
class G { static { this.ready = () => this.name; } }
console.log(G.ready());
"##,
    ),
    (
        "d0-descriptor-accessor-transitions",
        r##"const o = {};
Object.defineProperty(o, 'x', { get() { return this._x || 0; }, set(v) { this._x = v + 1; }, enumerable: true, configurable: true });
o.x = 5;
console.log(o.x, o._x);
const d = Object.getOwnPropertyDescriptor(o, 'x');
console.log(typeof d.get, typeof d.set, d.enumerable, d.configurable, 'value' in d);
Object.defineProperty(o, 'x', { value: 9 });
console.log(o.x, Object.keys(o).join(','), Object.getOwnPropertyDescriptor(o, 'x').writable);
try { Object.defineProperty(o, 'x', { value: 10 }); } catch (e) { console.log('redef', e.constructor.name); }
const base = { get g() { return this.v * 2; } };
const child = Object.create(base); child.v = 4;
console.log(child.g);
Object.defineProperty(child, 'g', { value: 99 });
console.log(child.g, base.g === undefined);
const proto = { set s(v) { this.recorded = v; } };
const c2 = Object.create(proto); c2.s = 12;
console.log(c2.recorded, Object.prototype.hasOwnProperty.call(c2, 's'));
try { Object.defineProperty({}, 'bad', { get() { return 1; }, value: 2 }); } catch (e) { console.log('mixed', e.constructor.name); }
const descObj = { get a() { return 1; }, b: 2 };
const desc = Object.getOwnPropertyDescriptor({ a: 1 }, 'a');
console.log(desc.writable, desc.enumerable, desc.configurable);
"##,
    ),
    (
        "d0-descriptor-object-ops",
        r##"const src = {}; Object.defineProperty(src, 'a', { get() { return 3; }, enumerable: true, configurable: true });
const target = Object.defineProperties({}, { b: { value: 2, writable: true }, c: { value: 4, enumerable: false } });
console.log(JSON.stringify(target), Object.keys(target).join(','), Object.getOwnPropertyNames(target).join(','));
const spread = { ...src };
console.log(spread.a, Object.getOwnPropertyDescriptor(spread, 'a').value);
const clone = Object.assign({}, src);
console.log(clone.a);
const d2 = Object.create(null, { x: { value: 1, enumerable: true } });
console.log(d2.x, Object.getPrototypeOf(d2), Object.keys(d2).join(','));
let log = [];
const obs = new Proxy({}, { defineProperty(t, k, d) { log.push('def ' + k); return Reflect.defineProperty(t, k, d); }, getOwnPropertyDescriptor(t, k) { log.push('gopd ' + k); return Reflect.getOwnPropertyDescriptor(t, k); } });
Object.defineProperties(obs, { a: { value: 1, enumerable: true }, b: { value: 2 } });
console.log(Object.getOwnPropertyNames(obs).join(','), log.join(','));
console.log('__proto__' in {});
const lit = { __proto__: { inherited: 5 }, own: 1 };
console.log(lit.inherited, Object.keys(lit).join(','), Object.getPrototypeOf(lit).inherited);
const computed = { ['__proto__']: { z: 9 }, y: 2 };
console.log(Object.keys(computed).join(','), Object.getPrototypeOf(computed) === Object.prototype);
"##,
    ),
    (
        "d0-freeze-seal-descriptor-flags",
        r##"const o = { a: 1, b: { c: 2 } };
Object.seal(o);
console.log(Object.isSealed(o), Object.isFrozen(o), Object.isExtensible(o));
o.a = 5; console.log(o.a);
try { delete o.a; } catch (e) {} console.log('a' in o);
o.b.c = 3; console.log(o.b.c);
Object.freeze(o);
console.log(Object.isFrozen(o), Object.isSealed(o));
try { o.a = 9; } catch (e) {} console.log('a', o.a);
try { o.d = 1; } catch (e) {} console.log('d' in o);
const d = Object.getOwnPropertyDescriptor(o, 'a');
console.log(d.writable, d.configurable, d.enumerable);
const p = Object.freeze(Object.preventExtensions({ x: 1 }));
console.log(Object.isFrozen(p), Object.isSealed(p));
const empty = Object.freeze({});
console.log(Object.isFrozen(empty), Object.isSealed(empty));
const arr = Object.freeze([1, 2]);
try { arr.push(3); } catch (e) { console.log('arr', e.constructor.name); }
console.log(arr.length);
console.log(Object.isFrozen(1), Object.isExtensible('x'), Object.isSealed(null));
"##,
    ),
    (
        "d0-promise-microtask-combinators",
        r##"const log = [];
Promise.all([Promise.resolve(1), 2, Promise.resolve().then(() => 3)]).then(v => log.push('all ' + v.join(',')));
Promise.race([Promise.resolve().then(() => 4), 5]).then(v => log.push('race ' + v));
Promise.any([Promise.reject('e1'), Promise.resolve(6)]).then(v => log.push('any ' + v));
Promise.allSettled([Promise.reject('r'), Promise.resolve(7)]).then(v => log.push('settled ' + v.map(x => x.status).join(',')));
Promise.resolve().then(() => log.push('m1')).then(() => log.push('m2'));
(async () => {
  for (let i = 0; i < 10; i++) await null;
  console.log(log.join('|'));
})();
"##,
    ),
    (
        "d0-proxy-array-hof-push",
        r##"const arr = [1, 2, 3];
const p = new Proxy(arr, { set(t, k, v, r) { if (k === 'length') { throw new Error('no length'); } return Reflect.set(t, k, v, r); } });
try { p.push(4); } catch (e) { console.log('push threw', e.message, arr.length); }
console.log(p[0], p.length, Array.isArray(p), Object.prototype.toString.call(p));
const p2 = new Proxy([10, 20], { get(t, k, r) { if (k === '0') return 99; return Reflect.get(t, k, r); } });
console.log(p2.map(x => x).join(','), [...p2].join(','));
const p3 = new Proxy({}, { get(t, k, r) { if (k === Symbol.iterator) return function* () { yield 1; yield 2; }; return Reflect.get(t, k, r); } });
console.log([...p3].join(','));
console.log(JSON.stringify(new Proxy({ a: 1, b: [2] }, { ownKeys(t) { return ['a', 'b']; } })));
"##,
    ),
    (
        "d0-proxy-construct-call",
        r##"function F(a, b) { this.sum = a + b; }
const p = new Proxy(F, { construct(target, args, nt) { return Reflect.construct(target, args, nt); } });
const o = new p(2, 3);
console.log(o.sum, o instanceof F, o instanceof p);
const p2 = new Proxy(F, { construct() { return 5; } });
try { new p2(1, 2); } catch (e) { console.log('prim threw', e.constructor.name); }
const p3 = new Proxy(F, { construct(target, args) { return { custom: args.length }; } });
console.log(new p3(1, 2, 3).custom, new p3() instanceof F);
const p4 = new Proxy(function named(x) { return x * 2; }, { apply(t, th, args) { return Reflect.apply(t, th, args) + 1; } });
console.log(p4(5), typeof p4, p4.name, p4.length);
try { new p4(2); } catch (e) { console.log('new threw', e.constructor.name); }
class C { constructor() { this.tag = new.target.name; } }
const PC = new Proxy(C, {});
console.log(new PC().tag, Reflect.construct(C, [], function D() {}).tag);
"##,
    ),
    (
        "d0-proxy-getprototypeof-invariants",
        r##"const t = Object.preventExtensions({});
const p = new Proxy(t, { getPrototypeOf() { return Array.prototype; } });
try { console.log(Reflect.getPrototypeOf(p) === Array.prototype); } catch (e) { console.log('gp threw', e.constructor.name); }
const p2 = new Proxy(t, { getPrototypeOf() { return Object.getPrototypeOf(t); } });
console.log('same', Reflect.getPrototypeOf(p2) === Object.prototype);
const t3 = { a: 1 };
const p3 = new Proxy(t3, { getPrototypeOf() { return null; } });
console.log('ext', Reflect.getPrototypeOf(p3));
const p4 = new Proxy(t3, { getPrototypeOf() { return 5; } });
try { console.log('prim', Reflect.getPrototypeOf(p4)); } catch (e) { console.log('prim threw', e.constructor.name); }
"##,
    ),
    (
        "d0-proxy-invariant-get",
        r##"const t = {};
Object.defineProperty(t, 'x', { value: 1, writable: false, configurable: false });
const p1 = new Proxy(t, { get() { return 2; } });
try { console.log('p1', p1.x); } catch (e) { console.log('p1 threw', e.constructor.name); }
const p2 = new Proxy(t, { get(target, k) { return Reflect.get(target, k); } });
console.log('p2', p2.x);
const t2 = {}; Object.defineProperty(t2, 'y', { get() { return 5; }, configurable: false });
const p3 = new Proxy(t2, { get() { return 6; } });
try { console.log('p3', p3.y); } catch (e) { console.log('p3 threw', e.constructor.name); }
const t3 = {}; Object.defineProperty(t3, 'z', { value: 7, writable: false, configurable: true });
const p4 = new Proxy(t3, { get() { return 8; } });
console.log('p4', p4.z);
"##,
    ),
    (
        "d0-proxy-invariant-has-delete",
        r##"const t = {}; Object.defineProperty(t, 'a', { value: 1, enumerable: true, configurable: false });
const p = new Proxy(t, { has() { return false; } });
try { console.log('has', 'a' in p); } catch (e) { console.log('has threw', e.constructor.name); }
const d = new Proxy(t, { deleteProperty() { return true; } });
try { console.log('del', delete d.a); } catch (e) { console.log('del threw', e.constructor.name); }
console.log(Object.keys(t).join(','));
const t2 = {}; Object.defineProperty(t2, 'hidden', { value: 1, enumerable: false, configurable: false });
const p2 = new Proxy(t2, { has() { return false; } });
try { console.log('has2', 'hidden' in p2); } catch (e) { console.log('has2 threw', e.constructor.name); }
const t3 = Object.preventExtensions({ b: 2 });
const p3 = new Proxy(t3, { has() { return false; } });
try { console.log('has3', 'b' in p3); } catch (e) { console.log('has3 threw', e.constructor.name); }
const p4 = new Proxy({}, { has() { return true; } });
try { console.log('has4', 'ghost' in p4); } catch (e) { console.log('has4 threw', e.constructor.name); }
"##,
    ),
    (
        "d0-proxy-invariant-ownkeys",
        r##"const t = { a: 1 }; Object.defineProperty(t, 'b', { value: 2, enumerable: false, configurable: false });
const p = new Proxy(t, { ownKeys() { return ['a']; } });
try { console.log('keys', Object.getOwnPropertyNames(p).join(',')); } catch (e) { console.log('keys threw', e.constructor.name); }
const p2 = new Proxy(t, { ownKeys() { return ['a', 'a', 'b']; } });
try { console.log('dup', Object.getOwnPropertyNames(p2).join(',')); } catch (e) { console.log('dup threw', e.constructor.name); }
const p3 = new Proxy(t, { ownKeys() { return ['a', 'b', 'c']; } });
try { console.log('extra', Object.getOwnPropertyNames(p3).join(',')); } catch (e) { console.log('extra threw', e.constructor.name); }
const p4 = new Proxy(t, { ownKeys() { return [1]; } });
try { console.log('nonstr', Object.getOwnPropertyNames(p4).join(',')); } catch (e) { console.log('nonstr threw', e.constructor.name); }
const t5 = Object.preventExtensions({ x: 1 });
const p5 = new Proxy(t5, { ownKeys() { return []; } });
try { console.log('nonext', Object.getOwnPropertyNames(p5).join(',')); } catch (e) { console.log('nonext threw', e.constructor.name); }
"##,
    ),
    (
        "d0-proxy-reflect-receiver",
        r##"const target = { get x() { return this.v; }, set x(n) { this.v = n * 2; } };
const recv = { v: 10 };
console.log(Reflect.get(target, 'x', recv));
Reflect.set(target, 'x', 4, recv);
console.log(recv.v, target.v);
const p = new Proxy(target, { get(t, k, r) { return k === 'x' ? 99 : Reflect.get(t, k, r); } });
const recv2 = { v: 3 };
console.log(Reflect.get(p, 'x', recv2));
console.log(Reflect.set({}, 'a', 1), Reflect.set({}, 'a', 1, Object.freeze({})));
let log = [];
const p2 = new Proxy({ a: 1 }, { defineProperty(t, k, d) { log.push(k + ':' + d.value); return Reflect.defineProperty(t, k, d); }, deleteProperty(t, k) { log.push('del ' + k); return Reflect.deleteProperty(t, k); } });
Object.defineProperty(p2, 'b', { value: 2, configurable: true });
delete p2.a;
console.log(log.join(','), JSON.stringify(p2));
console.log(Reflect.has({ x: 1 }, 'x'), Reflect.getOwnPropertyDescriptor({ x: 1 }, 'x').value);
"##,
    ),
    (
        "d0-proxy-revoked-ops",
        r##"const { proxy, revoke } = Proxy.revocable({ x: 1 }, { get(t, k) { return t[k]; } });
console.log(proxy.x);
revoke();
for (const op of [() => proxy.x, () => 'x' in proxy, () => Object.keys(proxy), () => proxy.x = 2, () => delete proxy.x, () => Reflect.ownKeys(proxy), () => Reflect.getPrototypeOf(proxy), () => Object.isExtensible(proxy), () => Object.preventExtensions(proxy)]) {
  try { console.log('op', op()); } catch (e) { console.log('revoked', e.constructor.name); }
}
revoke();
console.log('double-revoke-ok');
"##,
    ),
    (
        "d0-string-indexing-edges",
        r##"console.log('abc'.slice(-2), 'abc'.slice(1, -1), 'abc'.slice(3, 1), 'abc'.slice(-10, 10));
console.log('abc'.substring(2, 0), 'abc'.substring(-1, 2), 'abc'.substring(5));
console.log('a-b-c'.split('-', 2).join(','), 'abc'.split('', 2).join(','), ''.split('').length);
console.log('abc'.split(undefined).join(','), 'a,b'.split(/,/, 1).join(','));
console.log('abc'.replaceAll('', '-'), 'aaa'.replaceAll('a', 'b'));
console.log('abc'.padStart(5, 'xy'), 'abc'.padEnd(5, 'xy'), 'abc'.padStart(2, 'z'));
console.log('abc'.repeat(0), 'a'.repeat(3), ''.repeat(5));
console.log('  a b  '.trim(), '  a b  '.trimStart(), '  a b  '.trimEnd());
console.log('abc'.indexOf('b'), 'abc'.indexOf(''), 'abc'.indexOf('z'), 'abc'.indexOf('b', 2));
console.log('abc'.lastIndexOf('a', -1), 'abcabc'.lastIndexOf('abc'), 'abc'.lastIndexOf('', 1));
console.log('abc'.includes('b', 2), 'abc'.startsWith('b', 1), 'abc'.endsWith('b', 2));
console.log('abc'.charAt(5), 'abc'.charCodeAt(5), 'abc'.codePointAt(5), 'abc'[5], 'abc'.at(-1));
"##,
    ),
    (
        "d0-string-replace-advanced",
        r##"console.log('abc'.replace('b', (m, off, s) => m.toUpperCase() + off + s.length));
console.log('aaa'.replace(/a/g, (m, i) => i));
console.log('abc'.replace(/b/, '$&-$`-$\'-$\'-$$'));
let calls = [];
'abc'.replace(/./g, (m, ...rest) => { calls.push(m + ':' + rest.slice(0, 3).join('/')); return m; });
console.log(calls.join(','));
console.log('a1b2'.match(/\d/g).join(','), 'abc'.match(/z/));
console.log([... 'a1b2'.matchAll(/(\d)/g)].map(m => m[1] + m.index).join(','));
console.log('a1b2'.search(/\d/), 'abc'.search(/z/));
const r = /b/;
console.log('abc'.replace(r, '[$$]'));
console.log('x'.replace(/(x)/, '$1$1$01'));
"##,
    ),
    (
        "d0-string-unicode-wellformed",
        r##"const s = 'a\u00e9\ud83d\ude42b';
console.log(s.length, [...s].length, Array.from(s).map(c => c.codePointAt(0)).join(','));
console.log(s.codePointAt(2), s.charCodeAt(2), s.at(2).length);
console.log(s.slice(1, 4).length, s.substring(1, 4).length);
console.log('\ud800'.isWellFormed(), '\ud800'.toWellFormed().length, 'a\udc00b'.isWellFormed());
console.log('\ud800'.toWellFormed().charCodeAt(0), 'abc'.isWellFormed());
console.log('ß'.toUpperCase(), 'İ'.toLowerCase().length);
console.log('a'.localeCompare('b') < 0, 'a'.localeCompare('a'));
"##,
    ),
    (
        "d0-symbol-protocols",
        r##"const splitObj = { [Symbol.split](str) { return [str.length, 'x']; } };
console.log('abcd'.split(splitObj).join(':'));
const rep = { [Symbol.replace](s, r) { return s + '|' + r + '|' + arguments[0].length; } };
console.log('abc'.replace(rep, 'Z'));
const se = { [Symbol.search](s) { return s.indexOf('b'); } };
console.log('abc'.search(se));
const m = { [Symbol.match](s) { return ['M', s.length]; } };
console.log('abc'.match(m).join('-'));
const op = { [Symbol.toPrimitive](h) { return h; } };
console.log(`${op}`, op + '', op * 1);
const box = { valueOf() { return 10; }, toString() { return 'ten'; } };
console.log(box + 1, String(box), `${box}`);
const holey = { length: 2, 0: 'a', [Symbol.isConcatSpreadable]: true };
console.log([0].concat(holey).join(','));
console.log(String(Symbol.iterator), Symbol.iterator.toString().slice(0, 20));
"##,
    ),
    (
        "d0-symbol-wellknown-concat",
        r##"class Even { static [Symbol.hasInstance](x) { return typeof x === 'number' && x % 2 === 0; } }
console.log(1 instanceof Even, 2 instanceof Even);
const o = { [Symbol.toPrimitive](hint) { return hint === 'number' ? 42 : 'str'; } };
console.log(+o, `${o}`, o + '');
const tagged = { [Symbol.toStringTag]: 'Custom' };
console.log(Object.prototype.toString.call(tagged), String(tagged));
const arr = [1, 2]; arr[Symbol.isConcatSpreadable] = false;
console.log([0].concat(arr).length, [0].concat(arr)[1]);
const coll = { [Symbol.iterator]() { let i = 0; return { next() { return i < 2 ? { value: i++, done: false } : { value: undefined, done: true }; } }; } };
console.log([...coll].join(','), Array.from(coll).join(','));
const re = /a/g;
re[Symbol.match] = () => 'custom';
console.log('aaa'.match(re));
console.log(Symbol.keyFor(Symbol.for('k')) === 'k', Symbol.keyFor(Symbol('k')), Symbol.for('k') === Symbol.for('k'));
console.log(typeof Symbol(), String(Symbol('d')), Symbol('d').description, Symbol().description);
"##,
    ),
    (
        "d0-symbol-wrapper-methods",
        r##"const s = Symbol('w');
const w = Object(s);
console.log(typeof w, w instanceof Symbol, Object.prototype.toString.call(w));
console.log(w.valueOf() === s, w.description);
try { console.log(String(w)); } catch (e) { console.log('strw', e.constructor.name); }
console.log(w == s, w === s);
let called = 0;
const s2 = Symbol();
const o = { [s2]: 7 };
console.log(s2 in o, o[s2], Object.keys(o).length, Object.getOwnPropertySymbols(o)[0] === s2);
const w2 = Object(s2);
console.log(Object.getOwnPropertyDescriptor(Symbol.prototype, 'description').get.call(w2));
try { +w2; } catch (e) { console.log('unary', e.constructor.name); }
try { `${s2}`; } catch (e) { console.log('tmpl', e.constructor.name); }
try { new Symbol('x'); } catch (e) { console.log('new', e.constructor.name); }
try { Symbol.prototype.toString.call({}); } catch (e) { console.log('call', e.constructor.name); }
console.log(Symbol.prototype.valueOf.call(w) === s);
console.log(Symbol.iterator.description, typeof Symbol.asyncIterator, Symbol.matchAll === Symbol.matchAll);
"##,
    ),
    (
        "d0-typedarray-buffer-slice",
        r##"const bi = new BigInt64Array([1n, -2n, 3n]);
console.log(bi.join(','), bi.reduce((a, b) => a + b, 0n), bi.map(x => x * 2n).join(','));
const bu = new BigUint64Array([1n, 2n]);
console.log(bu.at(-1), bu.includes(2n), bu.indexOf(3n));
const ab = new ArrayBuffer(8);
const views = [new Uint8Array(ab), new Uint16Array(ab), new Int32Array(ab)];
views[0][0] = 1; views[0][1] = 2; views[0][2] = 3; views[0][3] = 4;
console.log(views[1][0], views[2][0], ab.byteLength);
const slice = ab.slice(2, 4);
console.log(slice.byteLength, new Uint8Array(slice)[0]);
const ta = new Uint8Array([1, 2, 3, 4]);
const sub = ta.subarray(1, 3);
ta[1] = 9;
console.log(sub.join(','), sub.buffer === ta.buffer, sub.byteOffset, sub.length);
const withBuf = new Uint8Array([2, 1]);
console.log(withBuf.buffer === withBuf.buffer, Object.prototype.toString.call(withBuf));
"##,
    ),
    (
        "d0-typedarray-element-conversion",
        r##"const u8 = new Uint8Array([255, 256, -1, 1.5, NaN]);
console.log(u8.join(','));
const u8c = new Uint8ClampedArray([-2, 2.5, 3.5, 300, NaN]);
console.log(u8c.join(','));
const i8 = new Int8Array([128, -129, 127]);
console.log(i8.join(','));
const f32 = new Float32Array([0.1, 1 / 3, 1e40, -0]);
console.log(f32[0], f32[1], f32[2], Object.is(f32[3], -0));
const f64 = new Float64Array([0.1, NaN, -0]);
console.log(f64[0], Number.isNaN(f64[1]), Object.is(f64[2], -0));
const ta = new Int16Array([1, 2, 3]);
console.log(ta.at(-1), ta.at(-5), ta[5], ta[-1], ta['1']);
console.log(ta.slice(1).join(','), ta.subarray(-2).join(','), ta.indexOf(2), ta.includes(5));
console.log(ta.map(x => x * 2).join(','), ta.filter(x => x > 1).join(','), ta.reduce((a, b) => a + b, 0));
const set = new Int8Array(4);
set.set([1, 2], 1);
console.log(set.join(','), set.subarray(1, 3).join(','));
try { set.set([1, 2], 3); } catch (e) { console.log('set throw', e.constructor.name); }
console.log(new Uint8Array(3).fill(7, 1).join(','), new Int32Array([3, 1, 2]).sort().join(','));
console.log(new Uint8Array([1, 2, 3]).reverse().join(','), new Uint8Array([1,2]).toString());
"##,
    ),
    (
        "d0-math-pow-round-edges",
        r##"console.log(Math.pow(-1, Infinity), Math.pow(-1, -Infinity), Math.pow(1, Infinity), Math.pow(1, -Infinity));
console.log(Math.pow(-1, 3), Math.pow(-2, 2), Math.pow(0, 0), Math.pow(2, -1));
console.log(Math.round(0.49999999999999994), Math.round(-0.49999999999999994), Object.is(Math.round(-0.5), -0));
console.log(Math.round(-2.5), Math.round(2.5), Math.round(4503599627370495.5));
"##,
    ),
    (
        "d0-number-toexponential-radix",
        r##"console.log((123.456).toExponential(2));
console.log((123.456).toExponential());
console.log((0).toExponential(2), (-0).toExponential(), (0.000123).toExponential(1));
console.log((-123.456).toExponential(1), (1e21).toExponential(2), (1.5).toExponential(0));
console.log(typeof (1).toExponential, (1).toExponential.name);
console.log((1e21).toString(16), (2 ** 53).toString(36), (255).toString(2), (0.5).toString(2));
console.log((2.5).toExponential(0), (0.125).toExponential(1), (-2.5).toExponential(0));
console.log((Infinity).toExponential(101), (-Infinity).toExponential(-1), NaN.toExponential(101));
console.log((9007199254740994).toString(3));
try { (1).toExponential(101); } catch (e) { console.log(e.name); }
"##,
    ),
    (
        "d0-defineproperty-descriptor-object",
        r##"const o = {};
for (const bad of [undefined, null, 5, 'x', true]) {
  try { Object.defineProperty(o, 'a', bad); console.log('obj ok'); } catch (e) { console.log('obj', e.name); }
  try { console.log('ref', Reflect.defineProperty(o, 'a', bad)); } catch (e) { console.log('ref', e.name); }
  try { Object.defineProperties(o, { a: bad }); console.log('many ok'); } catch (e) { console.log('many', e.name); }
}
console.log('keys', Object.keys(o).length, 'a' in o);
const inherited = Object.create({ value: 5, enumerable: true });
Object.defineProperty(o, 'b', inherited);
console.log(o.b, Object.keys(o).join(','), Object.getOwnPropertyDescriptor(o, 'b').enumerable);
let log = [];
const gd = { get value() { log.push('v'); return 7; }, enumerable: true };
const o2 = {};
Object.defineProperty(o2, 'c', gd);
console.log(o2.c, log.join(','));
const arrDesc = [];
arrDesc.value = 9;
arrDesc.enumerable = true;
Object.defineProperty(o2, 'd', arrDesc);
console.log(o2.d, Object.keys(o2).join(','));
const o3 = {};
try { Object.defineProperties(o3, { a: { value: 1 }, b: 5 }); } catch (e) { console.log('atomic', e.name); }
console.log('atomic-a', 'a' in o3);
const o4 = {};
try { Object.defineProperty(o4, 'x', { get: 5 }); } catch (e) { console.log('getter', e.name); }
console.log('getter-a', 'x' in o4);
const rd = []; rd.value = 8;
console.log('reflect-arr', Reflect.defineProperty(o4, 'z', rd), o4.z);
"##,
    ),
];

const D0_BUILTIN_CASES: &[(&str, &str)] = &[
    (
        "d0-builtin-util-deprecate",
        r#"const util = require('util');
const fn = util.deprecate(function (x) { return x * 2; }, 'oldFn');
console.log(fn(3));
console.log(typeof fn);
const obj = { k: 7, m: util.deprecate(function (a) { return this.k + a; }, 'oldMethod') };
console.log(obj.m(5));
console.log(fn.length >= 0, fn.name === 'deprecated' || fn.name === '');
"#,
    ),
    (
        "d0-builtin-util-inspect-types",
        r#"const util = require('util');
console.log(util.inspect({ a: [1, { b: 'x' }] }));
console.log(util.inspect([1, 2, 3], { depth: 0 }));
console.log(util.inspect([1, 2, 3], { depth: null }));
console.log(util.format('%s=%d', 'x', 3));
console.log(util.format('%j', { a: 1 }));
console.log(util.types.isDate(new Date(0)), util.types.isRegExp(/x/), util.types.isMap(new Map()), util.types.isSet(new Set()));
console.log(util.types.isTypedArray(new Uint16Array(2)), util.types.isUint8Array(new Uint8Array(1)), util.types.isUint8Array(new Uint16Array(1)));
console.log(util.types.isInt16Array(new Int16Array(1)), util.types.isFloat64Array(new Float64Array(1)));
console.log(util.types.isPromise(Promise.resolve(1)), util.types.isArrayBuffer(new ArrayBuffer(4)));
console.log(util.types.isNumberObject(new Number(1)), util.types.isStringObject(new String('x')), util.types.isBoxedPrimitive(new Boolean(false)));
console.log(util.types.isSymbolObject(Object(Symbol('s'))), util.types.isBigIntObject(Object(1n)));
console.log(util.types.isNativeError(new Error('e')), util.types.isNativeError(new TypeError('t')));
function foo() {}
console.log(util.inspect(foo));
"#,
    ),
    (
        "d0-builtin-events",
        r#"const EventEmitter = require('events');
const ee = new EventEmitter();
const log = [];
function a() { log.push('a'); }
function b() { log.push('b'); }
ee.on('x', a);
ee.prependOnceListener('x', b);
console.log(ee.listenerCount('x'));
console.log(ee.listeners('x').length);
console.log(ee.eventNames().join(','));
ee.emit('x');
ee.emit('x');
console.log(log.join(','));
console.log(ee.rawListeners('x').length);
console.log(ee.getMaxListeners());
console.log(ee.setMaxListeners(Infinity) === ee, ee.getMaxListeners());
ee.removeListener('x', a);
console.log(ee.listenerCount('x'), ee.eventNames().length);
console.log(EventEmitter.listenerCount(ee, 'x'));
console.log(ee.emit('missing'));
const ee2 = new EventEmitter();
ee2.once('one', function (v) { log.push('one' + v); });
ee2.emit('one', 1);
ee2.emit('one', 2);
console.log(log.join(','));
"#,
    ),
    (
        "d0-builtin-process-emitter",
        r#"const log = [];
function handler(v) { log.push('c' + v); }
console.log(typeof process.on, typeof process.kill, typeof process.reallyExit, typeof process.pid);
console.log(process.listenerCount('custom'));
process.on('custom', handler);
console.log(process.listeners('custom').length);
process.emit('custom', 5);
console.log(log.join(','));
process.removeListener('custom', handler);
console.log(process.listenerCount('custom'));
process.on('custom', handler);
process.removeAllListeners('custom');
console.log(process.listenerCount('custom'));
"#,
    ),
    (
        "d0-builtin-querystring",
        r#"const qs = require('querystring');
const o = qs.parse('a=1&b=two+words&a=3');
console.log(o.a.join(','), o.b);
console.log(qs.stringify({ a: [1, 2], b: 'x y' }));
console.log(qs.escape('a b&c'));
console.log(qs.unescape('a%20b%26c'));
console.log(qs.parse('x=1;y=2', ';').y);
console.log(qs.parse('k').k === '');
"#,
    ),
    (
        "d0-builtin-url",
        r#"const url = require('url');
console.log(url.format({ protocol: 'https', hostname: 'example.com', pathname: '/a b', search: '?q=1', hash: '#h' }));
console.log(url.resolve('http://example.com/a/b', '../c'));
console.log(url.parse('https://user:pw@example.com:8080/p?q=1#h').hostname);
console.log(url.fileURLToPath('file:///tmp/a%20b'));
console.log(url.pathToFileURL('/tmp/a b').href);
console.log(new url.URL('https://a.test/x?y=1').pathname);
console.log(url.URL === URL, url.URLSearchParams === URLSearchParams);
"#,
    ),
    (
        "d0-builtin-timers",
        r#"const timers = require('timers');
console.log(typeof timers.setTimeout, typeof timers.clearImmediate);
const tp = require('timers/promises');
tp.setTimeout(10, 'done').then((v) => console.log(v));
tp.setImmediate('now').then((v) => console.log(v));
"#,
    ),
    (
        "d0-builtin-assert",
        r#"const assert = require('assert');
assert.equal(1, '1');
assert.strictEqual(1, 1);
const log = [];
try { assert.strictEqual(1, '1'); } catch (e) { log.push(e.name); }
try { assert.ok(false, 'bad'); } catch (e) { log.push(e.name + ':' + e.message); }
console.log(log.join(','));
assert.throws(function () { throw new Error('x'); });
console.log(typeof assert.equal, typeof assert.fail);
"#,
    ),
    (
        "d0-builtin-fs-promises-shape",
        r#"const fs = require('fs');
const fsp = require('fs/promises');
console.log(fsp === fs.promises);
console.log(typeof fsp.readFile, typeof fsp.writeFile, typeof fsp.stat, typeof fsp.mkdir, typeof fsp.rm);
console.log(typeof fs.readFileSync, typeof fs.existsSync);
"#,
    ),
    (
        "d0-object-assign-function-props",
        "function f() {}\nf.x = 1;\nconst o = Object.assign({}, f);\nconsole.log(o.x);\n",
    ),
    (
        "d0-string-replace-callback",
        "console.log(\"a.b.c\".replace(\".\", (m, off) => \"[\" + off + \"]\"));\nconsole.log(\"a.b.c\".replaceAll(\".\", (m, off) => \"[\" + off + \"]\"));\n",
    ),
    (
        "d0-custom-test-method-on-function",
        "function f() {}\nf.test = (s) => \"T:\" + s;\nconsole.log(f.test(\"x\"));\n",
    ),
    (
        "d0-object-destructure-null-message",
        "try { const { a = 1 } = null; } catch (e) { console.log(e.name + \":\" + e.message); }\n",
    ),
    (
        "d0-function-call-apply-composition",
        "const call = Function.call;\nfunction uncurryThis(f) { return function() { return call.apply(f, arguments); }; }\nconst idx = uncurryThis(Array.prototype.indexOf);\nconsole.log(idx([1, 2, 3], 2));\n",
    ),
    (
        "d0-builtin-crypto-depth2",
        r#"const crypto = require('crypto');
console.log(crypto.createHash('sha256').update('hello').digest('hex'));
console.log(crypto.createHmac('sha256', 'key').update('hello').digest('hex'));
console.log(crypto.createHmac('sha1', Buffer.from('key')).update('hi').digest('hex'));
const h = crypto.createHmac('md5', 'k'); h.update('a'); h.update('b'); console.log(h.digest('hex'));
console.log(crypto.hash('sha256', 'hello', 'hex'));
const r1 = crypto.randomBytes(8);
console.log(r1.length, Buffer.isBuffer(r1), crypto.randomBytes(0).length);
const fill = Buffer.alloc(4);
const same = crypto.randomFillSync(fill);
console.log(fill.length, same === fill);
console.log(crypto.timingSafeEqual(Buffer.from('ab'), Buffer.from('ab')), crypto.timingSafeEqual(Buffer.from('ab'), Buffer.from('cd')));
try { crypto.timingSafeEqual(Buffer.from('a'), Buffer.from('ab')); } catch (e) { console.log(e.name); }
const r = crypto.randomInt(5); console.log(r >= 0 && r < 5, Number.isInteger(r));
crypto.randomBytes(3, (err, buf) => { console.log('cb', err === null, buf.length); });
"#,
    ),
    (
        "d0-builtin-util-depth2",
        r#"const util = require('util');
console.log(util.format('%d %i %s', 10n, 7n, 3n));
console.log(util.format('x', {a:1}));
console.log(util.isDeepStrictEqual({a:[1,2]}, {a:[1,2]}), util.isDeepStrictEqual({a:1},{a:'1'}));
console.log(util.isArray([]), util.isArray(new Uint8Array(1)));
console.log(util.isError);
console.log(typeof util.formatWithOptions, util.formatWithOptions({}, '%s', 'ok'));
console.log(util.types.isDataView(new DataView(new ArrayBuffer(4))), util.types.isDataView(new Uint8Array(1)));
console.log(util.types.isProxy(new Proxy({}, {})), util.types.isProxy({}));
async function af() {}; function* gf() {};
console.log(util.types.isAsyncFunction(af), util.types.isGeneratorFunction(gf), util.types.isAsyncFunction(function(){}));
console.log(util.types.isUint8ClampedArray(new Uint8ClampedArray(1)));
"#,
    ),
    (
        "d0-builtin-process-depth2",
        r#"console.log(typeof process.arch, process.arch.length > 0);
console.log(typeof process.ppid, typeof process.title, typeof process.execPath);
console.log(process.execArgv.length, Array.isArray(process.execArgv));
console.log(typeof process.hrtime, typeof process.hrtime.bigint, typeof process.uptime, typeof process.memoryUsage, typeof process.cpuUsage, typeof process.emitWarning);
const a = process.hrtime(); const b = process.hrtime(a); console.log(b.length, b[0] >= 0, b[1] >= 0);
const t1 = process.hrtime.bigint(); let s=0; for (let i=0;i<1000;i++) s+=i; const t2 = process.hrtime.bigint(); console.log(t2 >= t1);
const m = process.memoryUsage(); console.log(Object.keys(m).sort().join(','), typeof m.rss, m.rss > 0);
const c = process.cpuUsage(); console.log(typeof c.user, typeof c.system);
const warn = [];
process.on('warning', (w) => warn.push(w.name + ':' + w.message + ':' + w.code));
process.emitWarning('careful', 'CustomWarning', 'W1');
setImmediate(() => console.log(warn.join(',')));
const orig = process.cwd(); console.log(typeof orig, orig.length > 0);
try { process.chdir('/definitely/not/a/real/dir'); } catch(e) { console.log('chdir-err', e.name); }
"#,
    ),
    (
        "d0-builtin-url-depth2",
        r#"console.log(URL.canParse('https://example.com/x'), URL.canParse('not a url'), URL.canParse('/x', 'https://example.com'));
const parsed = URL.parse('https://a.test:8080/p?q=1#h');
console.log(parsed.hostname, parsed.port, parsed.searchParams.get('q'));
console.log(URL.parse('nope'));
const sp = new URLSearchParams('a=1&b=2&a=3');
console.log(sp.has('a'), sp.has('a','3'), sp.has('a','9'));
sp.delete('a','3'); console.log(sp.toString());
sp.sort(); console.log(sp.toString());
const sp2 = new URLSearchParams();
sp2.append('b','2'); sp2.append('a','1'); sp2.append('b','1');
sp2.sort(); console.log(sp2.toString());
const u = new URL('https://x.test/?a=1'); u.searchParams.append('b','2'); console.log(u.search, u.href);
"#,
    ),
    (
        "d0-builtin-events-depth2",
        r#"const events = require('events');
const EventEmitter = events;
const ee = new EventEmitter();
console.log(typeof events.once, typeof events.getEventListeners, typeof events.getMaxListeners, typeof events.setMaxListeners);
console.log(events.getMaxListeners(ee));
events.setMaxListeners(22, ee);
console.log(ee.getMaxListeners(), events.getMaxListeners(ee));
const f = () => {};
ee.on('x', f);
console.log(events.getEventListeners(ee, 'x').length);
ee.removeListener('x', f);
events.once(ee, 'ping').then((args) => {
  console.log('once', args.length, args[0], args[1]);
  console.log('after', ee.listenerCount('ping'), ee.listenerCount('error'));
});
ee.emit('ping', 'a', 2);
const ee2 = new EventEmitter();
events.once(ee2, 'ok').catch((e) => console.log('rejected', e.message));
ee2.emit('error', new Error('boom'));
"#,
    ),
    (
        "d0-builtin-stream-from-depth2",
        r#"const { Readable } = require('stream');
const r = Readable.from(['a', 'b']);
const out = [];
r.on('data', (d) => out.push(String(d)));
r.on('end', () => console.log('readable', out.join('')));
const r3 = Readable.from(new Set(['p', 'q']));
const out3 = [];
r3.on('data', (d) => out3.push(String(d)));
r3.on('end', () => console.log('set', out3.join('')));
"#,
    ),
    (
        "d0-builtin-stream-push-depth2",
        r#"const { Readable } = require('stream');
const r2 = new Readable();
console.log('paused', r2.isPaused());
const out2 = [];
r2.on('data', (d) => out2.push(String(d)));
r2.push('x');
r2.push('y');
r2.on('end', () => console.log('pushed', out2.join(','), 'paused', r2.isPaused()));
r2.push(null);
r2.pause(); console.log('after-pause', r2.isPaused()); r2.resume();
"#,
    ),
    (
        "d0-builtin-stream-pass-through-depth2",
        r#"const { PassThrough, Writable } = require('stream');
const pt = new PassThrough();
const got = [];
pt.on('data', (d) => got.push(String(d)));
pt.write('hi');
pt.end('!');
pt.on('end', () => console.log('pt', got.join('')));
const w = new Writable();
console.log('methods', typeof w.write, typeof w.cork, w.cork(), w.uncork());
"#,
    ),
    (
        "d0-builtin-timers-depth2",
        r#"const t = setTimeout(() => console.log('fired'), 20);
console.log(typeof t.ref, typeof t.unref, typeof t.hasRef, typeof t.refresh, typeof t.close);
console.log(t.hasRef(), t.ref() === t, t.unref() === t, t.hasRef());
t.ref();
console.log(t.hasRef());
const t2 = setTimeout(() => console.log('refresh-fire'), 12);
console.log(t2.refresh() === t2);
const t3 = setImmediate(() => console.log('immediate'));
console.log(t3.hasRef());
const un = setTimeout(() => console.log('unref-runs'), 8);
un.unref();
const alive = setTimeout(() => console.log('alive'), 30);
console.log('alive-ref', alive.hasRef());
"#,
    ),
    (
        "d0-builtin-crypto-hashes-depth3",
        r#"const crypto = require('crypto');
console.log(crypto.createHash('sha224').update('hello').digest('hex'));
console.log(crypto.createHash('sha384').update('hello').digest('hex'));
console.log(crypto.createHash('sha512').update('hello').digest('hex'));
console.log(crypto.createHash('sha512-256').update('hello').digest('hex'));
console.log(crypto.createHash('SHA-256').update('hello').digest('hex'));
console.log(crypto.createHmac('sha384', 'key').update('hello').digest('hex'));
console.log(crypto.createHmac('sha512', 'key').update('hello').digest('hex'));
console.log(crypto.hash('sha512', 'hello', 'hex'));
const hashes = crypto.getHashes();
console.log(hashes.includes('sha384'), hashes.includes('sha512'), hashes.includes('sha512-256'));
"#,
    ),
    (
        "d0-builtin-crypto-keyobject-depth3",
        r#"const crypto = require('crypto');
const k = crypto.createSecretKey(Buffer.from('secret'));
console.log(k.type, k.symmetricKeySize, k.asymmetricKeyType, k instanceof crypto.KeyObject);
console.log(Buffer.isBuffer(k.export()), k.export().toString());
console.log(JSON.stringify(k.export({format: 'jwk'})));
const k2 = crypto.createSecretKey('secret', 'utf8');
console.log(k.equals(k2), k.equals(crypto.createSecretKey('other')));
try { crypto.KeyObject.from(k); } catch (e) { console.log('from', e.name); }
console.log(crypto.createHmac('sha256', k).update('hi').digest('hex'));
try { crypto.sign('sha256', 'data', k); } catch (e) { console.log('signsecret', e.name); }
"#,
    ),
    (
        "d0-builtin-crypto-rsa-sign-depth3",
        r#"const crypto = require('crypto');
const jwkPriv = {"kty":"RSA","n":"w4ntXHKT9SimmAWtivBZGIFEWwxkHkug0RFxQc-I1zmLcO9OQ-YnGel-7pBuNdWVVBiOuKm5eWfSFVt2CiHiAQGGou0hAgPZ78xKGj2vee9Gh87tPaxJaTiVzhSLp3pzOIiOae9Tocc3zuDI93NeLi02idBDqgGCKhBWK-z8OM0","e":"AQAB","d":"ZzEw_KrS_nxXfr7wWPSCcHY3tr0RUROkaPEFji-SDdMmjZEdAqRBWmFpRUkfgHWY-uqC111qrnFl4zODVdGPzP7iwn4vIztD1ZoyQL7LhONoidHsznW94ArTJZ4rHIeNZfme0wD3BMPSDEd2f2PPCgfzXSo-Y7pr6mZk3izLoRk","p":"9hUtWJsn2Jtc4zaLj8t1D2swc-Hr4mK_bW6csGuiULSUHHM1ht4XEnLkt6kt6v54yEgGNh8RnIY4Grj5lXx6Kw","q":"y2tKb211yD6Nei7gwgWRB18_aid1W5x0Ooq-kGXBUBn_0Ao8LnkU911r445R6q6Rpp6-XF7ZFJ4dBWKooCv05w","dp":"ZuEtpxiezQEPEXLxX_mYhAy1Ig12t5u_GjofSeaF4qXMMiS8YRkinjToiBwztUYUKu9poWDV1RGMDSf-OE_lJw","dq":"XLQhsRRWaBKx0SwJ_AIjbROoR82Bu2Vaxs8yN4ZYChQ_M-VmNduyhWUK5SKYDHbQI_oWUOxcy_ueyDSFGrHNow","qi":"xfUPitsDtiJuXnGTMAA7SlmgQGyc5ncE66TmVlBBNALEvUFnhUAGsqcBk-NBIjS4RtRt0WYw3vDGcpkoU5eDjQ"};
const pubJwk = {kty: 'RSA', n: jwkPriv.n, e: jwkPriv.e};
const priv = crypto.createPrivateKey({key: jwkPriv, format: 'jwk'});
const pub = crypto.createPublicKey({key: pubJwk, format: 'jwk'});
console.log(priv.type, priv.asymmetricKeyType, pub.type, pub.asymmetricKeyType);
const sig = crypto.sign('sha256', 'hello', priv);
console.log(sig.length, sig.toString('base64'));
console.log(crypto.verify('sha256', 'hello', pub, sig));
console.log(crypto.verify('sha256', 'hello!', pub, sig));
const sig512 = crypto.sign('sha512', 'hello', priv);
console.log(sig512.toString('base64'));
console.log(crypto.verify('sha512', 'hello', pub, sig512));
const s = crypto.createSign('sha256'); s.update('hel'); s.update('lo');
console.log(s.sign(priv, 'base64'));
const v = crypto.createVerify('sha256'); v.update('hello');
console.log(v.verify(pub, sig));
console.log(Object.keys(priv.export({format:'jwk'})).join(','));
"#,
    ),
    (
        "d0-builtin-util-inspect-depth3",
        r#"const util = require('util');
console.log(Object.keys(util.inspect.defaultOptions).join(','));
console.log(typeof util.inspect.custom, util.inspect.custom === Symbol.for('nodejs.util.inspect.custom'));
const o = { [util.inspect.custom](depth, opts, inspect) { return 'CUSTOM(' + depth + ',' + typeof inspect + ',' + (inspect === util.inspect) + ')'; }, a: 1 };
console.log(util.inspect(o));
console.log(util.inspect({ x: o }));
console.log(util.inspect(o, { depth: 5 }));
const r = { [util.inspect.custom]() { return { a: 1 }; } };
console.log(util.inspect(r));
console.log(util.inspect({ b: 1, a: 2, c: { z: 1, y: 2 } }, { sorted: true }));
console.log(util.inspect({ a: 1, b: 2 }, { compact: false }));
console.log(util.inspect([1, 2, 3, 4], { breakLength: 10 }));
console.log(util.inspect([1, 2, 3], { maxArrayLength: 2 }));
console.log(util.inspect([1, [2, [3, [4]]]]));
console.log(util.inspect([1, [2, [3, [4]]]], { depth: 1 }));
console.log(util.inspect([1, [2]], { depth: 0 }));
const o2 = { [util.inspect.custom]() { return 42; } };
console.log(util.inspect(o2));
"#,
    ),
    (
        "d0-builtin-stream-surface-depth3",
        r#"const stream = require('stream');
const { Readable, Writable, PassThrough } = stream;
console.log(typeof Readable.prototype.push, typeof Readable.prototype.pause, typeof Readable.prototype.isPaused, typeof Readable.prototype.destroy, typeof Readable.prototype.setEncoding, typeof Readable.prototype.unpipe, typeof Readable.prototype.toArray);
console.log(typeof Writable.prototype.write, typeof Writable.prototype.end, typeof Writable.prototype.cork, typeof Writable.prototype.setDefaultEncoding, typeof Writable.prototype.read, typeof Readable.prototype.write);
const r = new Readable();
console.log('R', r.readable, r.writable, r.destroyed, r.readableEnded, r.readableFlowing);
const w = new Writable();
console.log('W', w.readable, w.writable, w.destroyed, w.writableEnded, w.writableFinished);
const pt = new PassThrough();
console.log('P', pt.readable, pt.writable, pt.destroyed);
const r2 = Readable.from([Buffer.from('a'), Buffer.from('b')]);
r2.setEncoding('utf8');
const out = [];
r2.on('data', (d) => out.push(typeof d + ':' + d));
r2.on('end', () => {
  console.log('encoded', out.join(','));
  const r3 = Readable.from(['x', 'y', 'z']);
  r3.toArray().then((arr) => {
    console.log('toArray', arr.join(','), Array.isArray(arr));
    const src = Readable.from(['1', '2']);
    const dst = new PassThrough();
    src.pipe(dst);
    const got = [];
    dst.on('data', (d) => got.push(String(d)));
    dst.on('end', () => console.log('piped', got.join('')));
  });
});
"#,
    ),
    (
        "d0-builtin-timers-abort-depth3",
        r#"const tp = require('timers/promises');
(async () => {
  const pre = new AbortController(); pre.abort();
  try { await tp.setTimeout(10, 'x', { signal: pre.signal }); console.log('nope'); } catch (e) { console.log('pre', e.name, e.code); }
  const pre2 = new AbortController(); pre2.abort();
  try { await tp.setImmediate('x', { signal: pre2.signal }); console.log('nope'); } catch (e) { console.log('preimm', e.name, e.code); }
  const c = new AbortController();
  const p = tp.setTimeout(50, 'late', { signal: c.signal });
  setTimeout(() => c.abort(), 5);
  try { console.log(await p); } catch (e) { console.log('during', e.name, e.code); }
  const c2 = new AbortController();
  const p2 = tp.setTimeout(5, 'ok', { signal: c2.signal });
  console.log('value', await p2);
  c2.abort(); console.log('after', c2.signal.aborted);
  const c3 = new AbortController();
  const p3 = tp.setImmediate('imm', { signal: c3.signal });
  console.log('immval', await p3);
  const c4 = new AbortController();
  const p4 = tp.setTimeout(10, 'never', { signal: c4.signal });
  c4.abort();
  try { await p4; } catch (e) { console.log('immabort', e.name); }
  console.log('done');
})();
"#,
    ),
];

const D0_HOST_CASES: &[(&str, &str)] = &[
    (
        "d0-builtin-fs-sync-depth2",
        r#"const fs = require('fs');
const path = require('path');
const os = require('os');
const dir = path.join(os.tmpdir(), 'ang-bi-fs-' + process.pid);
fs.mkdirSync(dir, {recursive:true});
const file = path.join(dir, 'a.txt');
fs.writeFileSync(file, 'hello');
console.log(fs.readFileSync(file, 'utf8'));
fs.appendFileSync(file, ' world');
console.log(fs.readFileSync(file, {encoding:'utf8'}));
console.log(fs.existsSync(file), fs.existsSync(path.join(dir,'missing')));
const st = fs.statSync(file);
console.log(st.isFile(), st.isDirectory(), st.isSymbolicLink(), st.size);
console.log(fs.realpathSync(file).endsWith('/a.txt'));
fs.copyFileSync(file, path.join(dir,'b.txt'));
console.log(fs.readdirSync(dir).sort().join(','));
fs.renameSync(file, path.join(dir,'c.txt'));
console.log(fs.readdirSync(dir).sort().join(','));
fs.unlinkSync(path.join(dir,'b.txt'));
console.log(fs.readdirSync(dir).sort().join(','));
fs.rmSync(path.join(dir,'nope'), {force:true});
console.log('rmforce ok');
const sub = path.join(dir,'sub');
fs.mkdirSync(sub, {recursive:true});
console.log(fs.statSync(sub).isDirectory());
fs.rmdirSync(sub);
console.log(fs.existsSync(sub));
fs.rmSync(dir, {recursive:true, force:true});
console.log(fs.existsSync(dir));
"#,
    ),
    (
        "d0-builtin-fs-promises-depth2",
        r#"const fs = require('fs'); const path = require('path'); const os = require('os');
const dir = path.join(os.tmpdir(), 'ang-bi-fsp-' + process.pid);
const file = path.join(dir, 'p.txt');
(async () => {
  await fs.promises.mkdir(dir, {recursive:true});
  await fs.promises.writeFile(file, 'abc');
  console.log(await fs.promises.readFile(file, 'utf8'));
  const st = await fs.promises.stat(file);
  console.log(st.isFile(), st.size);
  console.log((await fs.promises.readdir(dir)).join(','));
  console.log((await fs.promises.realpath(file)).endsWith('/p.txt'));
  await fs.promises.appendFile(file, 'd');
  console.log(await fs.promises.readFile(file, 'utf8'));
  await fs.promises.copyFile(file, path.join(dir,'q.txt'));
  await fs.promises.rename(path.join(dir,'q.txt'), path.join(dir,'r.txt'));
  console.log((await fs.promises.readdir(dir)).sort().join(','));
  await fs.promises.unlink(path.join(dir,'r.txt'));
  try { await fs.promises.readFile(path.join(dir,'missing')); } catch (e) { console.log('readerr', typeof e.message); }
  await fs.promises.rm(path.join(dir,'missing'), {force:true});
  console.log('rmforce');
  const empty = path.join(dir, 'empty');
  await fs.promises.mkdir(empty);
  await fs.promises.rmdir(empty);
  console.log('rmdirEmpty', fs.existsSync(empty));
  await fs.promises.rm(dir, {recursive:true});
  console.log('done', fs.existsSync(dir));
})();
"#,
    ),
    (
        "d0-builtin-fs-callbacks-depth2",
        r#"const fs = require('fs'), path = require('path'), os = require('os');
const dir = path.join(os.tmpdir(), 'ang-bi-fscb-' + process.pid);
fs.mkdirSync(dir, {recursive:true});
const file = path.join(dir, 'cb.txt');
fs.writeFile(file, 'one', (err) => {
  console.log('w', err === null);
  fs.appendFile(file, 'two', (err2) => {
    console.log('a', err2 === null);
    fs.readFile(file, 'utf8', (err3, data) => {
      console.log('r', err3 === null, data);
      fs.copyFile(file, path.join(dir,'cb2.txt'), (err4) => {
        console.log('c', err4 === null);
        fs.readdir(dir, (err5, names) => {
          console.log('l', err5 === null, names.sort().join(','));
          fs.unlink(file, (err6) => {
            console.log('u', err6 === null);
            fs.rm(dir, {recursive:true}, (err7) => console.log('end', err7 === null));
          });
        });
      });
    });
  });
});
"#,
    ),
    (
        "d0-builtin-fs-error-codes-depth3",
        r#"const fs = require('fs'), path = require('path'), os = require('os');
const dir = path.join(os.tmpdir(), 'ang-bi-fserr-' + process.pid);
fs.mkdirSync(dir, {recursive:true});
fs.writeFileSync(path.join(dir, 'a.txt'), 'x');
function show(label, fn) { try { fn(); console.log(label, 'none'); } catch (e) { console.log(label, e.code, e.syscall); } }
show('read', () => fs.readFileSync(path.join(dir, 'missing')));
show('readdir', () => fs.readdirSync(path.join(dir, 'missing')));
show('stat', () => fs.statSync(path.join(dir, 'missing')));
show('access', () => fs.accessSync(path.join(dir, 'missing')));
show('unlink', () => fs.unlinkSync(path.join(dir, 'missing')));
show('mkdir', () => fs.mkdirSync(dir));
show('rmdir', () => fs.rmdirSync(dir));
show('readdirfile', () => fs.readdirSync(path.join(dir, 'a.txt')));
show('rmdirmissing', () => fs.rmdirSync(path.join(dir, 'missing')));
(async () => {
  try { await fs.promises.readFile(path.join(dir, 'missing')); } catch (e) { console.log('p-read', e.code, e.syscall); }
  try { await fs.promises.stat(path.join(dir, 'missing')); } catch (e) { console.log('p-stat', e.code, e.syscall); }
  try { await fs.promises.mkdir(dir); } catch (e) { console.log('p-mkdir', e.code, e.syscall); }
  fs.unlink(path.join(dir, 'missing'), (e) => {
    console.log('cb-unlink', e.code, e.syscall);
    fs.rmSync(dir, {recursive:true, force:true});
    console.log('done');
  });
})();
"#,
    ),
    (
        "d0-builtin-events-once-wrapper-depth4",
        r#"const { EventEmitter, once, getEventListeners, listenerCount } = require('events');
const e = new EventEmitter();
function a() { console.log('a'); }
function b() { console.log('b'); }
e.on('x', a);
e.once('x', b);
const raw = e.rawListeners('x');
console.log('raw', raw.length, raw[0] === a, raw[1] === b, typeof raw[1].listener, raw[1].listener === b, raw[1].name);
console.log('listeners', e.listeners('x')[0] === a, e.listeners('x')[1] === b);
e.emit('x');
console.log('after', e.listenerCount('x'));
const e2 = new EventEmitter();
e2.once('y', b);
e2.removeListener('y', b);
e2.emit('y');
console.log('removed-once', e2.listenerCount('y'));
const e3 = new EventEmitter();
const calls = [];
function c() { calls.push('c'); }
e3.once('z', c);
const w = e3.rawListeners('z')[0];
w();
console.log('direct-wrapper', calls.length, e3.listenerCount('z'));
const e4 = new EventEmitter();
const evs = [];
e4.on('newListener', (ev, fn) => evs.push('new:' + ev + ':' + fn.name));
e4.on('removeListener', (ev, fn) => evs.push('rem:' + ev + ':' + fn.name));
function m() {}
e4.on('m', m);
e4.removeListener('m', m);
e4.on('v', a);
e4.removeAllListeners('v');
console.log('meta', evs.join(','));
const e5 = new EventEmitter();
const err = new Error('oops');
try { e5.emit('error', err); } catch (x) { console.log('rethrow', x === err, x.message); }
const e6 = new EventEmitter();
const p = once(e6, 'val');
e6.emit('val', 7);
p.then(([v]) => console.log('once-promise', v));
console.log('getEL', getEventListeners(e, 'x').length, listenerCount(e, 'x'));
"#,
    ),
    (
        "d0-builtin-util-inspect-depth4",
        r#"const util = require('util');
const o = { a: 1, b: 2 };
Object.defineProperty(o, 'hidden', { value: 9, enumerable: false });
Object.defineProperty(o, 'getter', { get() { return 42; }, enumerable: true });
console.log('1', util.inspect(o));
console.log('2', util.inspect(o, { showHidden: true }));
console.log('3', util.inspect(o, { getters: true }));
console.log('4', util.inspect(o, { getters: true, showHidden: true }));
console.log('5', util.inspect({ s: 'abcdefghij' }, { maxStringLength: 4 }));
console.log('6', util.inspect('abcdefghij', { maxStringLength: 4 }));
console.log('7', util.inspect('abcdefghij', { maxStringLength: 0 }));
console.log('8', util.inspect(123456789, { numericSeparator: true }));
console.log('9', util.inspect(1234.5678, { numericSeparator: true }));
console.log('10', util.inspect(12345678901234567890n, { numericSeparator: true }));
console.log('11', util.inspect(Object(Symbol('x'))));
console.log('12', util.inspect(Object(2n)));
console.log('13', util.inspect(async function af() {}));
console.log('14', util.inspect(function* g() {}));
console.log('15', util.inspect(new ArrayBuffer(4)));
const sym = Symbol('s');
const o2 = { [sym]: 1 };
console.log('16', util.inspect(o2));
Object.defineProperty(o2, 'hid', { value: 2, enumerable: false });
console.log('17', util.inspect(o2, { showHidden: true }));
const custom = { [util.inspect.custom](depth, opts) { return 'D=' + depth + ':' + opts.showHidden + ':' + opts.getters + ':' + opts.maxStringLength; } };
console.log('18', util.inspect(custom));
console.log('19', util.inspect(custom, { showHidden: true }));
"#,
    ),
    (
        "d0-builtin-stream-prototype-depth4",
        r#"const stream = require('stream');
const { Readable, Writable, PassThrough, Transform, Duplex } = stream;
console.log('proto', Object.getPrototypeOf(PassThrough.prototype) === Transform.prototype, Object.getPrototypeOf(Transform.prototype) === Duplex.prototype, Object.getPrototypeOf(Duplex.prototype) === Readable.prototype, Object.getPrototypeOf(Readable.prototype) === stream.Stream.prototype, Object.getPrototypeOf(Writable.prototype) === stream.Stream.prototype);
const p = new PassThrough();
console.log('inst', p instanceof PassThrough, p instanceof Transform, p instanceof Duplex, p instanceof Readable, p instanceof Writable, p instanceof stream.Stream, new Readable() instanceof Writable);
console.log('om', new Readable().readableObjectMode, new Writable().writableObjectMode);
const src = new Readable({ read() {} });
const dst = new Writable({ write(c, e, cb) { cb(); } });
const evs = [];
dst.on('pipe', (s) => evs.push('pipe:' + (s === src)));
dst.on('unpipe', (s) => evs.push('unpipe:' + (s === src)));
console.log('piped', src.pipe(dst) === dst, dst.listenerCount('unpipe'));
setImmediate(() => {
  console.log('evs1', evs.join(','));
  src.unpipe(dst);
  console.log('unpipe-count', dst.listenerCount('unpipe'));
  setImmediate(() => {
    console.log('evs2', evs.join(','));
    const t = new Transform({ transform(c, e, cb) { cb(null, String(c).toUpperCase()); } });
    const out = [];
    t.on('data', (d) => out.push(String(d)));
    t.on('end', () => console.log('transform', out.join('|')));
    t.write('ab');
    t.end('cd');
    const got = [];
    const w = new Writable({ write(c, e, cb) { got.push(String(c)); cb(); } });
    let fin = 0;
    w.on('finish', () => fin++);
    w.write('x'); w.write('y'); w.end();
    const d = new Readable({ read() {} });
    const dev = [];
    d.on('error', (e) => dev.push('error:' + e.message));
    d.on('close', () => dev.push('close'));
    d.destroy(new Error('bad'));
    setTimeout(() => {
      console.log('write', got.join(''), fin);
      console.log('destroy', d.destroyed, dev.join(','));
      const om = new Transform({ objectMode: true, transform(c, e, cb) { cb(null, { n: c }); } });
      const oo = [];
      om.on('data', (x) => oo.push(x.n));
      om.end(1);
      setTimeout(() => console.log('objmode', om.readableObjectMode, om.writableObjectMode, oo.join(',')), 10);
    }, 10);
  });
});
"#,
    ),
    (
        "d0-builtin-crypto-errors-depth4",
        r#"const crypto = require('crypto');
const show = (label, fn) => { try { fn(); console.log(label, 'none'); } catch (e) { console.log(label, e.code, e.name); } };
show('randomInt-eq', () => crypto.randomInt(5, 5));
show('randomInt-zero', () => crypto.randomInt(0));
show('randomInt-rev', () => crypto.randomInt(10, 5));
show('randomInt-frac', () => crypto.randomInt(1.5));
show('randomBytes-neg', () => crypto.randomBytes(-1));
show('randomBytes-nan', () => crypto.randomBytes(NaN));
show('randomBytes-str', () => crypto.randomBytes('4'));
show('timing-len', () => crypto.timingSafeEqual(Buffer.from('a'), Buffer.from('ab')));
show('timing-type', () => crypto.timingSafeEqual('a', 'a'));
show('createHash-none', () => crypto.createHash());
show('createHash-num', () => crypto.createHash(123));
show('createHash-bad', () => crypto.createHash('nope'));
show('createHmac-none', () => crypto.createHmac('sha256'));
show('secret-none', () => crypto.createSecretKey());
show('secret-num', () => crypto.createSecretKey(5));
show('export-der', () => crypto.createSecretKey('secret').export({ format: 'der', type: 'pkcs8' }));
console.log('rb-frac', crypto.randomBytes(1.5).length);
console.log('export-buf', crypto.createSecretKey('secret').export().toString());
const h = crypto.createHash('sha256').update('a');
const h2 = h.copy();
h2.update('b');
console.log('copy', h.digest('hex'), h2.digest('hex'));
const big = new Uint8Array(70000);
try { crypto.getRandomValues(big); } catch (e) { console.log('quota', e.name, e.code, e instanceof Error); }
console.log('grv', (() => { const a = new Uint8Array(4); return crypto.getRandomValues(a) === a && a.length === 4; })());
"#,
    ),
    (
        "d0-builtin-fs-callbacks-depth4",
        r#"const fs = require('fs'), path = require('path'), os = require('os');
const dir = path.join(os.tmpdir(), 'ang-fs-seq-' + process.pid);
fs.mkdirSync(dir, {recursive:true});
const f = path.join(dir, 'a.txt');
fs.writeFile(f, 'hello', (e) => {
  console.log('write', e === null);
  fs.readFile(f, 'utf8', (e2, d) => {
    console.log('read', e2 === null, d);
    fs.readFile(f, (e2b, d2) => {
      console.log('readbuf', e2b === null, Buffer.isBuffer(d2), d2.toString());
      fs.stat(f, (e3, st) => {
        console.log('stat', e3 === null, st.isFile(), st.isDirectory(), st.size, typeof st.mode);
        fs.readdir(dir, (e4, list) => {
          console.log('readdir', e4 === null, list.join(','));
          fs.exists(f, (ex) => {
            console.log('exists', ex);
            fs.exists(path.join(dir, 'nope'), (ex2) => {
              console.log('exists2', ex2);
              fs.realpath(f, (e5, rp) => {
                console.log('realpath', e5 === null, rp.endsWith('a.txt'));
                fs.mkdir(path.join(dir, 'sub', 'deep'), {recursive:true}, (e6) => {
                  console.log('mkdir-rec', e6 === null);
                  fs.mkdir(dir, (e7) => {
                    console.log('mkdir-exists', e7 && e7.code, e7 && e7.syscall);
                    fs.rmdir(path.join(dir, 'sub'), (e8) => {
                      console.log('rmdir-nonempty', e8 && e8.code, e8 && e8.syscall);
                      fs.readFile(path.join(dir, 'missing'), (e9) => {
                        console.log('missing', e9.code, e9.syscall, e9.path === path.join(dir, 'missing'));
                        fs.rmSync(dir, {recursive:true, force:true});
                        console.log('done');
                      });
                    });
                  });
                });
              });
            });
          });
        });
      });
    });
  });
});
"#,
    ),
    (
        "d0-builtin-url-parse-depth4",
        r#"const url = require('url');
const p = url.parse('/foo?bar=1&baz=2', true);
console.log('query', JSON.stringify(p.query), p.search, p.pathname);
const p2 = url.parse('/foo?bar=1');
console.log('raw', p2.query, typeof p2.query);
const p3 = url.parse('http://x.com/a?q=1', true);
console.log('q2', p3.query.q, p3.hostname);
for (const bad of ['not a url', 'http://']) {
  try { new URL(bad); } catch (e) { console.log('baderr', e.name, e.code, e.input === bad); }
}
console.log('canparse', URL.canParse('https://a.com'), URL.canParse('nope'));
const parsed = URL.parse('https://a.com/x?y=1');
console.log('urlparse', parsed && parsed.href, parsed && parsed.searchParams.get('y'));
"#,
    ),
    (
        "d0-builtin-util-format-parseargs-depth5",
        r#"const util = require('util');
console.log(1, util.format('%d-%i-%f', 3.7, '3.9x', '2.5x'));
console.log(2, util.format('%s-%s', -0, 10n));
console.log(3, util.format('%%'));
console.log(4, util.format('%%', 1));
console.log(5, util.format('%s', { toString() { return 'custom'; } }));
console.log(6, util.format('%j', { a: 1 }));
const { parseArgs } = util;
const p = parseArgs({ args: ['-a', '1', '--foo=bar', 'pos'], options: { a: { type: 'string' }, foo: { type: 'string' } }, allowPositionals: true });
console.log(7, JSON.stringify(p));
const q = parseArgs({ args: ['-x', '1', '-x', '2'], options: { x: { type: 'string', multiple: true } } });
console.log(8, JSON.stringify(q));
const t = parseArgs({ args: ['-a', '1', '--', 'p'], options: { a: { type: 'string' } }, allowPositionals: true, tokens: true });
console.log(9, JSON.stringify(t));
const show = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.code; } };
console.log(10, show(() => parseArgs({ args: ['--nope'], options: {} })));
console.log(11, show(() => parseArgs({ args: ['p'] })));
console.log(12, show(() => parseArgs({ args: ['-a'], options: { a: { type: 'string' } } })));
console.log(13, JSON.stringify(parseArgs({ args: ['-ab'], options: { a: { type: 'boolean' }, b: { type: 'boolean' } } })));
"#,
    ),
    (
        "d0-builtin-events-on-off-depth5",
        r#"const { EventEmitter, on, once } = require('events');
const e = new EventEmitter();
const order = [];
const a = () => order.push('a');
const b = () => order.push('b');
e.on('x', a); e.prependListener('x', b); e.on('x', a);
e.emit('x');
console.log(1, order.join(','));
e.off('x', a);
console.log(2, e.listenerCount('x'));
const e2 = new EventEmitter();
e2.once('y', (v) => console.log(3, v));
e2.emit('y', 7); e2.emit('y', 8);
const e3 = new EventEmitter();
e3.on('error', (err) => console.log(4, err.message));
e3.emit('error', new Error('boom'));
(async () => {
  const e4 = new EventEmitter();
  let n = 0;
  (async () => {
    for await (const [v] of on(e4, 'tick')) {
      console.log(5, v);
      if (++n === 2) break;
    }
    console.log(6, 'done');
  })();
  e4.emit('tick', 1);
  e4.emit('tick', 2);
  await new Promise((r) => setTimeout(r, 10));
  const e5 = new EventEmitter();
  const p = once(e5, 'v');
  e5.emit('v', 42);
  const arr = await p;
  console.log(7, arr.join(','));
})();
"#,
    ),
    (
        "d0-builtin-stream-async-depth5",
        r#"const { Readable, Transform, PassThrough } = require('stream');
(async () => {
  const r = Readable.from([1,2,3], { objectMode: true });
  const got = [];
  for await (const v of r) got.push(v);
  console.log(1, got.join(','));
  const out = [];
  const t = new Transform({ transform(c,e,cb) { cb(null, String(c).toUpperCase()); }, flush(cb) { this.push('!'); cb(); } });
  t.on('data', d => out.push(String(d)));
  t.end('hi');
  await new Promise(res => t.on('end', res));
  console.log(2, out.join(''), t.writableFinished);
  const a = new PassThrough(); const b = new PassThrough(); const res = [];
  b.on('data', d => res.push(String(d)));
  b.on('end', () => console.log(3, res.join('')));
  a.end('xyz'); a.pipe(b);
  await new Promise(r => setTimeout(r, 20));
  console.log(4, 'done');
})();
"#,
    ),
    (
        "d0-builtin-crypto-cipher-depth5",
        r#"const crypto = require('crypto');
const { PassThrough } = require('stream');
(async () => {
  const key = Buffer.alloc(32, 0), iv = Buffer.alloc(16, 0);
  const c = crypto.createCipheriv('aes-256-cbc', key, iv);
  const enc = Buffer.concat([c.update('hello'), c.final()]);
  console.log(1, enc.toString('hex'));
  const d = crypto.createDecipheriv('aes-256-cbc', key, iv);
  console.log(2, Buffer.concat([d.update(enc), d.final()]).toString());
  const ctr = crypto.createCipheriv('aes-128-ctr', Buffer.alloc(16, 5), Buffer.alloc(16, 0));
  const e2 = Buffer.concat([ctr.update('abcdefghijklmnopqrstuvwxyz'), ctr.final()]);
  console.log(3, e2.toString('hex'));
  const c3 = crypto.createCipheriv('aes-256-ecb', key, null);
  c3.setAutoPadding(false);
  console.log(4, Buffer.concat([c3.update(Buffer.alloc(16, 0)), c3.final()]).toString('hex'));
  console.log(5, crypto.getCiphers().includes('aes-256-cbc'), crypto.getCiphers().includes('aes-128-ctr'));
  console.log(6, crypto.createHmac('sha256', 'key').update('msg').digest('hex'));
  const h = crypto.createHash('sha256');
  const hp = new Promise(res => h.on('end', res));
  h.on('readable', () => { let chunk; while ((chunk = h.read()) !== null) console.log(7, chunk.toString('hex')); });
  h.write('ab'); h.end('c');
  await hp;
  console.log(8, 'end');
  const cipher = crypto.createCipheriv('aes-256-cbc', key, iv);
  const out = [];
  const cp = new Promise(res => cipher.on('end', res));
  cipher.on('data', x => out.push(Buffer.from(x)));
  const ps = new PassThrough();
  ps.end('hello');
  ps.pipe(cipher);
  await cp;
  console.log(9, Buffer.concat(out).toString('hex'));
})();
"#,
    ),
    (
        "d0-builtin-fs-stat-fd-depth5",
        r#"const fs = require('fs'), path = require('path'), os = require('os');
const dir = path.join(os.tmpdir(), 'ang-bi-fs5-' + process.pid);
fs.mkdirSync(dir, {recursive:true});
const file = path.join(dir, 'a.txt');
fs.writeFileSync(file, 'hello');
const st = fs.statSync(file);
console.log(1, st.isFile(), st.isDirectory(), st.isSymbolicLink(), st.mtime instanceof Date, st.atime instanceof Date, st.mtimeMs > 0);
console.log(2, fs.lstatSync(file).isFile(), fs.lstatSync(file).isSymbolicLink());
console.log(3, fs.readdirSync(dir, {withFileTypes:true}).map(d => d.name + ':' + d.isFile() + ':' + d.isDirectory()).join(','));
const fd = fs.openSync(file, 'r'); const buf = Buffer.alloc(5); const n = fs.readSync(fd, buf, 0, 5, 0); fs.closeSync(fd);
console.log(4, n, buf.toString());
const wfd = fs.openSync(path.join(dir, 'b.txt'), 'w'); console.log(5, fs.writeSync(wfd, 'abc')); fs.closeSync(wfd);
console.log(6, fs.readFileSync(path.join(dir, 'b.txt'), 'utf8'));
try { fs.readFileSync(file, 'badenc'); } catch (e) { console.log(7, e.code, e.name); }
(async () => {
  try { await fs.promises.readFile(file, 'badenc'); } catch (e) { console.log(8, e.code, e.name); }
  try { await fs.promises.stat(path.join(dir, 'missing')); } catch (e) { console.log(9, e.code, e.syscall); }
  console.log(10, (await fs.promises.lstat(file)).isFile());
  fs.unlinkSync(path.join(dir, 'b.txt')); fs.rmSync(dir, {recursive:true, force:true});
  console.log(11, fs.existsSync(dir));
})();
"#,
    ),
    (
        "d0-builtin-url-encoding-depth5",
        r#"const u = new URL('https://a.com/c d?q=a b#h i');
console.log(1, u.href);
u.pathname = '/e f'; u.search = '?x=1 2'; u.hash = '#g h';
console.log(2, u.href);
console.log(3, u.searchParams.get('x'));
const sp = new URLSearchParams('a=1&b=2&a=3'); sp.sort(); console.log(4, sp.toString(), sp.size);
u.searchParams.append('z', '4'); console.log(5, u.href);
console.log(6, URL.canParse('/x', 'https://a.com'));
"#,
    ),
    (
        "d0-builtin-timers-interval-depth5",
        r#"const tp = require('timers/promises');
(async () => {
  const order = [];
  setTimeout(() => order.push('b'), 1);
  setTimeout(() => order.push('a'), 0);
  await tp.setTimeout(20);
  console.log(1, order.join(','));
  let n = 0;
  for await (const v of tp.setInterval(5, 'tick')) {
    console.log(2, v, ++n);
    if (n === 2) break;
  }
  const ac = new AbortController(); ac.abort('stop');
  try { for await (const v of tp.setInterval(5, 'x', { signal: ac.signal })) { console.log('no', v); break; } } catch (e) { console.log(3, e.name, e.code); }
  console.log(4, typeof tp.setInterval);
})();
"#,
    ),
    (
        "d0-builtin-path-os-process-buffer-depth5",
        r#"const path = require('path'), os = require('os'), process = require('process');
console.log(1, path.resolve('/a','b'), path.resolve('/a','/b','c'), path.relative('/a/b','/a/b/c/d'));
console.log(2, typeof os.release(), os.release().length > 0, typeof os.hostname(), os.hostname().length > 0);
console.log(3, Array.isArray(os.cpus()), os.cpus().length > 0, typeof os.totalmem(), os.totalmem() > 0, os.loadavg().length, typeof os.networkInterfaces(), typeof os.userInfo().username);
console.log(4, typeof process.release.name, process.release.name, typeof process.features, typeof process.exit, typeof process.stdout.write);
console.log(5, JSON.stringify(Buffer.from([1,2])), Buffer.from('0102','hex').swap16().toString('hex'));
console.log(6, Buffer.from('x').toJSON().type, Buffer.from([2,1]).swap16().toString('hex'));
"#,
    ),
    (
        "d0-builtin-timers-scheduler-depth4",
        r#"const tp = require('timers/promises');
(async () => {
  const v = await tp.scheduler.wait(5);
  console.log('wait', v);
  const y = await tp.scheduler.yield();
  console.log('yield', y);
  const c = new AbortController();
  setTimeout(() => c.abort(), 5);
  try { await tp.scheduler.wait(50, { signal: c.signal }); } catch (e) { console.log('abort', e.name, e.code); }
  console.log('keys', ['scheduler','setTimeout','setImmediate'].every(k => k in tp));
  console.log('sched', typeof tp.scheduler.wait, typeof tp.scheduler.yield);
})();
"#,
    ),
    (
        "d0-builtin-stream-async-from-depth6",
        r#"const { Readable } = require('stream');
(async () => {
  async function* gen() { yield 'a'; yield 'b'; yield Buffer.from('c'); }
  const out = [];
  for await (const chunk of Readable.from(gen())) out.push(String(chunk));
  console.log(1, out.join(','));
  const ai = { [Symbol.asyncIterator]() { let i = 0; return { next() { i++; return Promise.resolve(i <= 2 ? { value: i * 10, done: false } : { value: undefined, done: true }); } }; } };
  const out2 = [];
  for await (const x of Readable.from(ai)) out2.push(x);
  console.log(2, out2.join(','));
  const sync = [];
  for await (const x of Readable.from([7, 8])) sync.push(x);
  console.log(3, sync.join(','));
})();
"#,
    ),
    (
        "d0-builtin-stream-promises-depth6",
        r#"const { Readable, Writable, PassThrough } = require('stream');
const { pipeline, finished } = require('stream/promises');
(async () => {
  const src = Readable.from(['x', 'y']);
  const pass = new PassThrough();
  const got = [];
  const dst = new Writable({ write(chunk, enc, cb) { got.push(String(chunk)); cb(); } });
  await pipeline(src, pass, dst);
  console.log(1, got.join(','));
  let fin = false;
  const r = Readable.from(['z']);
  const fp = finished(r).then(() => { fin = true; });
  const seen = [];
  for await (const c of r) seen.push(String(c));
  await fp;
  console.log(2, seen.join(','), fin);
})();
"#,
    ),
    (
        "d0-builtin-events-on-options-depth6",
        r#"const { EventEmitter, on } = require('events');
(async () => {
  const e = new EventEmitter();
  const ac = new AbortController();
  const it = on(e, 'x', { signal: ac.signal })[Symbol.asyncIterator]();
  const p = it.next();
  setTimeout(() => ac.abort(new Error('why')), 5);
  try { await p; console.log(1, 'no'); } catch (err) { console.log(1, err.name, err.code, err.cause && err.cause.message); }
  const e2 = new EventEmitter();
  const ac2 = new AbortController(); ac2.abort();
  try { on(e2, 'z', { signal: ac2.signal }); console.log(2, 'no'); } catch (err) { console.log(2, err.name, err.code); }
  const e3 = new EventEmitter();
  const it3 = on(e3, 'w', { highWaterMark: 2 })[Symbol.asyncIterator]();
  e3.emit('w', 'a'); e3.emit('w', 'b');
  console.log(3, JSON.stringify(await it3.next()));
  console.log(4, JSON.stringify(await it3.next()));
})();
"#,
    ),
    (
        "d0-builtin-timers-interval-abort-depth6",
        r#"const { setInterval: setIntervalP } = require('timers/promises');
(async () => {
  const ac = new AbortController();
  const it = setIntervalP(100, 'tick', { signal: ac.signal });
  setTimeout(() => ac.abort(new Error('stop')), 5);
  try { await it.next(); console.log(1, 'no'); } catch (e) { console.log(1, e.name, e.code, e.cause && e.cause.message); }
  const ac2 = new AbortController(); ac2.abort();
  const it2 = setIntervalP(1, 'x', { signal: ac2.signal });
  try { await it2.next(); console.log(2, 'no'); } catch (e) { console.log(2, e.name, e.code); }
})();
"#,
    ),
    (
        "d0-builtin-crypto-gcm-depth6",
        r#"const crypto = require('crypto');
const key = Buffer.alloc(16, 0), iv = Buffer.alloc(12, 0);
const c = crypto.createCipheriv('aes-128-gcm', key, iv);
c.setAAD(Buffer.from(''));
const ct = Buffer.concat([c.update(Buffer.alloc(0)), c.final()]);
console.log(1, ct.toString('hex'), c.getAuthTag().toString('hex'));
const c2 = crypto.createCipheriv('aes-128-gcm', key, iv);
const ct2 = Buffer.concat([c2.update(Buffer.from('hello')), c2.final()]);
console.log(2, ct2.toString('hex'), c2.getAuthTag().toString('hex'));
const d = crypto.createDecipheriv('aes-128-gcm', key, iv);
d.setAuthTag(c2.getAuthTag());
console.log(3, Buffer.concat([d.update(ct2), d.final()]).toString());
try {
  const d2 = crypto.createDecipheriv('aes-128-gcm', key, iv);
  const bad = Buffer.from(c2.getAuthTag()); bad[0] ^= 1; d2.setAuthTag(bad);
  d2.update(ct2); d2.final();
  console.log(4, 'no');
} catch (e) { console.log(4, e.message); }
const c3 = crypto.createCipheriv('aes-128-gcm', key, iv);
c3.setAAD(Buffer.from('additional'));
const ct3 = Buffer.concat([c3.update(Buffer.from('hello')), c3.final()]);
console.log(5, ct3.toString('hex'), c3.getAuthTag().toString('hex'));
const d3 = crypto.createDecipheriv('aes-128-gcm', key, iv);
d3.setAAD(Buffer.from('additional'));
d3.setAuthTag(c3.getAuthTag());
console.log(6, Buffer.concat([d3.update(ct3), d3.final()]).toString());
"#,
    ),
    (
        "d0-builtin-crypto-kdf-dh-depth6",
        r#"const crypto = require('crypto');
console.log(1, crypto.pbkdf2Sync('password', 'salt', 1, 20, 'sha1').toString('hex'));
console.log(2, crypto.pbkdf2Sync('password', 'salt', 2, 32, 'sha256').toString('hex'));
console.log(3, crypto.scryptSync('password', 'salt', 16).toString('hex'));
console.log(4, Buffer.from(crypto.hkdfSync('sha256', Buffer.from('key'), Buffer.from('salt'), Buffer.from('info'), 16)).toString('hex'));
const dh1 = crypto.createDiffieHellman(512);
const dh2 = crypto.createDiffieHellman(dh1.getPrime(), dh1.getGenerator());
const k1 = dh1.generateKeys(), k2 = dh2.generateKeys();
const s1 = dh1.computeSecret(k2), s2 = dh2.computeSecret(k1);
console.log(5, s1.equals(s2), s1.length, dh1.getPrime().length, dh1.getGenerator().toString('hex'));
const modp = crypto.getDiffieHellman('modp5');
console.log(6, modp.getPrime().length, modp.getGenerator().toString('hex'));
"#,
    ),
    (
        "d0-builtin-util-inspect-depth6",
        r#"const util = require('util');
function inner() { return new Error('boom'); }
const e = inner();
const insp = util.inspect(e);
console.log(1, insp.split('\n')[0], insp.split('\n').length >= 2, insp.split('\n')[1].startsWith('    at '));
console.log(2, util.inspect({a:{b:{c:{d:1}}}}, {depth:1}));
console.log(3, util.inspect({a:1,b:2,c:3}, {breakLength:10}).replace(/\n/g, '|'));
console.log(4, util.format('%O', {a:{b:{c:{d:{e:1}}}}}));
console.log(5, util.format('%o', {a:{b:{c:{d:{e:1}}}}}).replace(/\n/g, '|'));
"#,
    ),
    (
        "d0-builtin-process-fidelity-depth6",
        r#"console.log(1, process.version.startsWith('v'), process.version.slice(1) === process.versions.node);
console.log(2, typeof process.title, process.stdout.writable, process.stdout.readable, process.stdout.writableEnded);
process.title = 'abc';
console.log(3, process.title);
process.stdout.write('a');
process.stdout.write('b\n');
process.stdout.write('c');
process.stdout.write('d\n');
console.log(4, 'e');
"#,
    ),
    (
        "d0-builtin-process-stdout-depth7",
        r#"const order = [];
process.stdout.write('first\n', () => order.push('cb1'));
process.stdout.write('second\n', (err) => order.push('cb2:' + (err === null)));
process.nextTick(() => order.push('tick'));
Promise.resolve().then(() => order.push('micro'));
setTimeout(() => { console.log('order', order.join(',')); }, 0);
"#,
    ),
    (
        "d0-builtin-util-inspect-accessor-depth7",
        r#"const util = require('util');
const a = { get x() { return 1; }, set y(v) {}, get z() { return 2; }, set z(v) {} };
console.log(1, util.inspect(a));
console.log(2, util.inspect(a, { getters: true }));
const sym = Symbol('s');
const b = { [sym]: 1, hidden: 2 };
Object.defineProperty(b, 'ne', { value: 3, enumerable: false });
console.log(3, util.inspect(b));
console.log(4, util.inspect(b, { showHidden: true }));
class C { constructor() { this.x = 1; } get g() { return 2; } }
console.log(5, util.inspect(new C()));
console.log(6, util.inspect(new C(), { showHidden: true }));
console.log(7, util.inspect(new C(), { showHidden: true, getters: true }));
const deep = { a: { b: { c: { d: { e: 1 } } } } };
console.log(8, util.inspect(deep, { depth: 0 }));
console.log(9, util.inspect(deep, { depth: null }).replace(/\n/g, '|'));
console.log(10, util.inspect(deep, { depth: Infinity }).replace(/\n/g, '|'));
const np = Object.create(null); np.a = 1; np[sym] = 2;
console.log(11, util.inspect(np));
console.log(12, util.inspect(np, { showHidden: true }));
"#,
    ),
    (
        "d0-builtin-stream-from-errors-depth7",
        r#"const { Readable, Writable } = require('stream');
const { pipeline } = require('stream/promises');
(async () => {
  async function* bad() { yield 'a'; yield 'b'; throw new Error('boom'); }
  const seen = [];
  try { for await (const c of Readable.from(bad())) seen.push(String(c)); } catch (e) { console.log(1, seen.join(','), e.message); }
  const ai = { [Symbol.asyncIterator]() { let i = 0; return { next() { i++; return i === 1 ? Promise.resolve({ value: 'x', done: false }) : Promise.reject(new Error('nope')); } }; } };
  const s2 = [];
  try { for await (const c of Readable.from(ai)) s2.push(String(c)); } catch (e) { console.log(2, s2.join(','), e.message); }
  try { await pipeline(Readable.from(['p', 'q']), new Writable({ write(c, e, cb) { cb(new Error('wfail')); } })); } catch (e) { console.log(3, e.message); }
  try { await pipeline(Readable.from(bad()), new Writable({ write(c, e, cb) { cb(); } })); } catch (e) { console.log(4, e.message); }
  const got = [];
  await pipeline(Readable.from(['1', '2', '3']), new Writable({ write(c, e, cb) { got.push(String(c)); cb(); } }));
  console.log(5, got.join(','));
})();
"#,
    ),
    (
        "d0-builtin-events-on-abort-pause-depth7",
        r#"const { EventEmitter, on } = require('events');
(async () => {
  const e = new EventEmitter();
  const log = [];
  e.pause = () => log.push('pause');
  e.resume = () => log.push('resume');
  const it = on(e, 'z', { highWaterMark: 1 })[Symbol.asyncIterator]();
  e.emit('z', 1); e.emit('z', 2);
  console.log(1, log.join(','), e.listenerCount('z'));
  console.log(2, JSON.stringify(await it.next()));
  console.log(3, log.join(','), e.listenerCount('z'));
  console.log(4, JSON.stringify(await it.next()));
  console.log(5, log.join(','), e.listenerCount('z'));
  const e3 = new EventEmitter();
  const it3 = on(e3, 'q')[Symbol.asyncIterator]();
  console.log(6, JSON.stringify(await it3.return()), e3.listenerCount('q'));
  const e2 = new EventEmitter();
  const ac = new AbortController();
  const it2 = on(e2, 'x', { signal: ac.signal })[Symbol.asyncIterator]();
  e2.emit('x', 'a');
  console.log(7, e2.listenerCount('x'));
  ac.abort();
  console.log(8, e2.listenerCount('x'));
  try { await it2.next(); } catch (err) { console.log(9, err.name, err.code, err.message); }
  const e4 = new EventEmitter();
  const it4 = on(e4, 'u')[Symbol.asyncIterator]();
  const np = it4.next();
  e4.emit('error', new Error('emitterr'));
  try { await np; } catch (err) { console.log(10, err.message); }
})();
"#,
    ),
    (
        "d0-builtin-crypto-async-callbacks-depth7",
        r#"const crypto = require('crypto');
(async () => {
  const log = [];
  await new Promise((res) => {
    log.push('start');
    crypto.pbkdf2('pw', 'salt', 1, 16, 'sha256', (err, key) => { log.push('pb:' + (err === null) + ':' + key.toString('hex')); res(); });
    log.push('after');
  });
  console.log(1, log.join('|'));
  const log2 = [];
  await new Promise((res) => {
    crypto.scrypt('pw', 'salt', 16, { N: 16, r: 1, p: 1 }, (err, key) => { log2.push('sc:' + (err === null) + ':' + key.length); res(); });
    log2.push('after');
  });
  console.log(2, log2.join('|'));
  const log3 = [];
  await new Promise((res) => {
    crypto.hkdf('sha256', Buffer.from('k'), Buffer.from('s'), Buffer.from('i'), 16, (err, key) => { log3.push('hk:' + (err === null) + ':' + Buffer.from(key).length); res(); });
    log3.push('after');
  });
  console.log(3, log3.join('|'));
  const log4 = [];
  await new Promise((res) => {
    crypto.randomBytes(4, (err, buf) => { log4.push('rb:' + (err === null) + ':' + (buf.length === 4)); res(); });
    log4.push('after');
  });
  console.log(4, log4.join('|'));
  const log5 = [];
  await new Promise((res) => {
    crypto.randomInt(1, 10, (err, n) => { log5.push('ri:' + (err === null) + ':' + (n >= 1 && n < 10)); res(); });
    log5.push('after');
  });
  console.log(5, log5.join('|'));
  const log6 = [];
  await new Promise((res) => {
    const buf = Buffer.alloc(4);
    crypto.randomFill(buf, 0, 4, (err) => { log6.push('rf:' + (err === null) + ':' + buf.length); res(); });
    log6.push('after');
  });
  console.log(6, log6.join('|'));
})();
"#,
    ),
    (
        "d0-builtin-crypto-dh-groups-depth7",
        r#"const crypto = require('crypto');
for (const n of ['modp1', 'modp2', 'modp5', 'modp14', 'modp15', 'modp16', 'modp17', 'modp18']) {
  const dh = crypto.getDiffieHellman(n);
  console.log(n, dh.getPrime().length, dh.getGenerator().toString('hex'), dh.getPrime('hex').length, dh.getPrime('base64').length);
}
const dh1 = crypto.createDiffieHellman(512);
const dh2 = crypto.createDiffieHellman(dh1.getPrime(), dh1.getGenerator());
const k1 = dh1.generateKeys('hex');
const k2 = dh2.generateKeys();
console.log(1, typeof k1, k1.length, k2 instanceof Buffer, dh1.getPublicKey('hex') === k1);
console.log(2, dh1.getPrivateKey('hex').length, dh1.getPublicKey('base64').length);
const s1 = dh1.computeSecret(k2, null, 'hex');
const s2 = dh2.computeSecret(k1, 'hex');
console.log(3, s1.length, s2.toString('hex') === s1, dh1.computeSecret(dh2.getPublicKey('base64'), 'base64').equals(s2));
const dh3 = crypto.createDiffieHellman(dh1.getPrime('base64'), 'base64', dh1.getGenerator('base64'), 'base64');
dh3.setPrivateKey(dh1.getPrivateKey('hex'), 'hex');
console.log(4, dh3.getPrivateKey().equals(dh1.getPrivateKey()), dh3.computeSecret(k2, 'hex').equals(dh1.computeSecret(k2)));
const show = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.code; } };
console.log(6, show(() => crypto.createDiffieHellman(256)));
console.log(7, show(() => crypto.getDiffieHellman('nope')));
console.log(8, show(() => crypto.createDiffieHellman(512).computeSecret(Buffer.alloc(1))));
"#,
    ),
    (
        "d0-builtin-querystring-sd-punycode-depth7",
        r#"const qs = require('querystring');
console.log(1, qs.stringify({ a: 1, b: 'x y', c: [1, 2], d: null, e: undefined, f: true }));
console.log(2, JSON.stringify(qs.parse('a=1&a=2&b=x+y&c=%E2%82%AC&d')));
console.log(3, qs.stringify({ a: '€' }, '|', ':'));
console.log(4, qs.escape('a b+c/€'), qs.unescape('a%20b+c%2F%E2%82%AC'));
const sd = require('string_decoder');
const d = new sd.StringDecoder('utf8');
const b = Buffer.from('€');
console.log(5, JSON.stringify(d.write(b.slice(0, 2))), JSON.stringify(d.write(b.slice(2))), JSON.stringify(d.end()));
console.log(6, JSON.stringify(d.write(Buffer.from([0xE2, 0x82])), JSON.stringify(d.end())));
console.log(7, sd.StringDecoder('utf8') instanceof sd.StringDecoder, typeof sd.StringDecoder);
const u = new sd.StringDecoder('utf16le');
console.log(8, JSON.stringify(u.write(Buffer.from([0x41, 0x00, 0x42]))), JSON.stringify(u.write(Buffer.from([0x00]))), JSON.stringify(u.end()));
const p = require('punycode');
console.log(9, p.encode('mañana.com'), p.toASCII('mañana.com'), p.decode('maana-pta'), p.toUnicode('xn--maana-pta.com'));
console.log(10, p.encode('☃-⌘'), p.toASCII('example.com'));
console.log(11, p.ucs2.encode([0x1F600]), p.ucs2.decode('😀').join(','));
console.log(12, p.toASCII('☃-⌘.com'), p.toUnicode('xn--n3h-5cd.com'));
"#,
    ),
    (
        "d0-builtin-zlib-basic-depth7",
        r#"const zlib = require('zlib');
const raw = Buffer.from('hello world hello world');
const gz = zlib.gzipSync(raw);
console.log(1, gz[0], gz[1], zlib.gunzipSync(gz).toString());
const df = zlib.deflateSync(raw);
console.log(2, zlib.inflateSync(df).toString(), zlib.inflateRawSync(zlib.deflateRawSync(raw)).toString());
console.log(3, zlib.crc32(raw), typeof zlib.crc32, zlib.constants.Z_OK, zlib.constants.Z_BEST_COMPRESSION);
zlib.gzip(raw, (err, buf) => {
  console.log(4, err === null, zlib.gunzipSync(buf).toString());
});
"#,
    ),
    (
        "d0-builtin-zlib-options-depth8",
        r#"const zlib = require('zlib');
const raw = Buffer.from('hello world hello world');
for (const lvl of [0, 6, 9]) {
  const gz = zlib.gzipSync(raw, { level: lvl });
  console.log('gz', lvl, gz.toString('hex'));
  const df = zlib.deflateSync(raw, { level: lvl });
  console.log('df', lvl, df.toString('hex'));
  const dr = zlib.deflateRawSync(raw, { level: lvl });
  console.log('dr', lvl, dr.toString('hex'));
}
const wb = zlib.deflateSync(raw, { windowBits: 9 });
console.log('wb', wb.toString('hex'), zlib.inflateSync(wb).toString());
const br = zlib.brotliCompressSync(raw);
console.log('brotli', br.toString('hex'), zlib.brotliDecompressSync(br).toString());
console.log('brotli-q0', zlib.brotliCompressSync(raw, { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: 0 } }).toString('hex'));
console.log('crc', zlib.crc32(raw, 123), zlib.crc32('hello'));
const show = (fn) => { try { fn(); return 'ok'; } catch (e) { return [e.name, e.code, e.errno, e.message].join('|'); } };
console.log('err1', show(() => zlib.gunzipSync(Buffer.from('not zlib'))));
console.log('err2', show(() => zlib.inflateSync(Buffer.alloc(0))));
console.log('err3', show(() => zlib.gzipSync('x', { level: 99 })));
console.log('err4', show(() => zlib.gzipSync('x', { level: 'x' })));
zlib.gzip(raw, (err, buf) => console.log('async', err === null, zlib.gunzipSync(buf).equals(raw)));
"#,
    ),
    (
        "d0-builtin-string-decoder-edges-depth8",
        r#"const { StringDecoder } = require('string_decoder');
const show = (enc, chunks) => {
  const d = new StringDecoder(enc);
  const out = [];
  for (const c of chunks) out.push(JSON.stringify(d.write(Buffer.from(c))));
  out.push(JSON.stringify(d.end()));
  console.log(enc, out.join('|'));
};
show('utf8', [[0xF0, 0x9F], [0x98, 0x80]]);
show('utf8', [[0xC0, 0x80], [0x41]]);
show('utf16le', [[0x3D, 0xD8], [0x00, 0xDE]]);
show('ascii', [[0x41, 0x80, 0xFF]]);
show('base64', [[0x66], [0x6F, 0x6F], [0x62, 0x61]]);
show('base64url', [[0x66], [0x6F, 0x6F], [0x62, 0x61, 0xFF]]);
show('hex', [[0x0A], [0xFF], [0x00, 0x01]]);
show('utf16le', [[0x41, 0x00, 0x42], [0x00, 0x43]]);
const d = new StringDecoder('utf8');
console.log('prop', d.encoding, JSON.stringify(d.write('hello')));
const showErr = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.name + '|' + e.code; } };
console.log('err', showErr(() => new StringDecoder('utf16be')), showErr(() => new StringDecoder('bogus')));
console.log('err2', showErr(() => new StringDecoder('utf8').write()), showErr(() => new StringDecoder('utf8').write(123)));
console.log('end2', JSON.stringify(d.end()), JSON.stringify(d.end()));
"#,
    ),
    (
        "d0-builtin-punycode-validation-depth8",
        r#"const p = require('punycode');
const show = (fn) => { try { const r = fn(); return typeof r === 'string' ? JSON.stringify(r) : r; } catch (e) { return e.name + '|' + (e.code === undefined ? 'u' : e.code) + '|' + e.message; } };
console.log(1, show(() => p.decode('-')));
console.log(2, show(() => p.decode('9999999999')));
console.log(3, show(() => p.ucs2.encode([-1])));
console.log(4, show(() => p.ucs2.encode([0x110000])));
console.log(5, show(() => p.ucs2.encode([0x1F600, 65])));
console.log(6, show(() => p.ucs2.decode('😀').join(',')));
console.log(7, show(() => p.toASCII('☃-⌘.com')));
console.log(8, show(() => p.decode('invalid-')));
"#,
    ),
    (
        "d0-builtin-crypto-dh-keys-depth8",
        r#"const crypto = require('crypto');
for (const bits of [512, 513, 520, 768, 1024]) {
  const dh = crypto.createDiffieHellman(bits);
  console.log('bits', bits, dh.getPrime().length, dh.getGenerator().toString('hex'));
}
const dh1 = crypto.createDiffieHellman(520);
const dh2 = crypto.createDiffieHellman(dh1.getPrime('base64url'), 'base64url', dh1.getGenerator(), 'buffer');
dh1.generateKeys();
dh2.generateKeys();
console.log('keys', dh1.getPublicKey('base64url').length, dh2.getPublicKey('base64url').length);
const s1 = dh1.computeSecret(dh2.getPublicKey(), null, 'base64url');
const s2 = dh2.computeSecret(dh1.getPublicKey('base64url'), 'base64url', 'base64url');
console.log('secret', s1.length, s1 === s2);
const show = (fn) => { try { const r = fn(); const v = (typeof r === 'object' && r !== null && r.length !== undefined) ? r.length : String(r); return 'ok:' + v; } catch (e) { return e.name + '|' + e.code + '|' + e.message; } };
console.log('enc', show(() => dh1.getPrime('bogus')), show(() => dh1.getPublicKey('pem')));
console.log('bad', show(() => crypto.createDiffieHellman(512).computeSecret(Buffer.alloc(64, 0))));
console.log('small', show(() => crypto.createDiffieHellman(512).computeSecret(Buffer.alloc(1))));
console.log('large', show(() => crypto.createDiffieHellman(512).computeSecret(Buffer.alloc(64, 255))));
const dhx = crypto.createDiffieHellman(512);
console.log('nopriv', show(() => dhx.computeSecret(Buffer.alloc(64, 1))));
console.log('setkeys', show(() => { const y = crypto.createDiffieHellman(512); y.setPrivateKey('01', 'hex'); return y.getPrivateKey().length; }));
"#,
    ),
    (
        "d0-builtin-events-on-lowwater-depth8",
        r#"const { EventEmitter, on } = require('events');
(async () => {
  const e = new EventEmitter();
  const log = [];
  e.pause = () => log.push('P');
  e.resume = () => log.push('R');
  const it = on(e, 'x', { highWaterMark: 3, lowWaterMark: 2 })[Symbol.asyncIterator]();
  for (let i = 1; i <= 5; i++) e.emit('x', i);
  const marks = [log.join('') || '-'];
  for (let i = 0; i < 4; i++) { await it.next(); marks.push(log.join('') || '-'); }
  console.log(1, marks.join('|'));
  const e2 = new EventEmitter();
  const it2 = on(e2, 'y', { highWaterMark: 1 })[Symbol.asyncIterator]();
  const l2 = [];
  e2.pause = () => l2.push('P'); e2.resume = () => l2.push('R');
  e2.emit('y', 'a');
  console.log(2, l2.join('') || '-');
  console.log(3, JSON.stringify(await it2.next()), l2.join('') || '-');
  const show = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.name + '|' + e.code; } };
  console.log(4, show(() => on(e2, 'z', { highWaterMark: -1 })), show(() => on(e2, 'z', { lowWaterMark: -1 })));
  console.log(5, show(() => on(e2, 'z', { highWaterMark: 1, lowWaterMark: 3 })));
})();
"#,
    ),
    (
        "d0-builtin-stream-flow-depth8",
        r#"const { Readable, Writable, PassThrough, pipeline } = require('stream');
(async () => {
  const r = new Readable({ read() {} });
  console.log(1, r.readableFlowing, r.readableLength, r.readableHighWaterMark);
  r.on('data', () => {});
  console.log(2, r.readableFlowing);
  r.removeAllListeners('data');
  console.log(3, r.readableFlowing);
  r.pause(); console.log(4, r.readableFlowing);
  r.resume(); console.log(5, r.readableFlowing);
  const r2 = new Readable({ read() {} });
  console.log(6, r2.push('a'), r2.readableLength, r2.push('b'), r2.readableLength);
  const p = new PassThrough({ highWaterMark: 2 });
  console.log(7, p.writableHighWaterMark, p.readableHighWaterMark);
  console.log(8, p.write('abc'), p.writableLength);
  const chunks = [];
  p.on('data', (c) => chunks.push(String(c)));
  p.end();
  await new Promise((res) => p.on('end', res));
  console.log(9, chunks.join(','), p.readableLength, p.writableLength);
  const w = new Writable({ highWaterMark: 2, write(c, e, cb) { setTimeout(cb, 5); } });
  console.log(10, w.write('abcd'), w.writableLength, w.writableNeedDrain);
  const drained = await new Promise((res) => { w.on('drain', () => res('drain')); setTimeout(() => res('timeout'), 100); });
  console.log(11, drained, w.writableLength, w.writableNeedDrain);
  const src = Readable.from(['a', 'b']);
  const dst = new Writable({ write(c, e, cb) { cb(new Error('bad')); } });
  let srcClosed = false; src.on('close', () => { srcClosed = true; });
  let srcErr = null; src.on('error', (e) => { srcErr = e.message; });
  try { await new Promise((res, rej) => pipeline(src, dst, (err) => err ? rej(err) : res())); } catch (e) { console.log(12, e.message); }
  console.log(13, src.destroyed, srcClosed, srcErr, dst.destroyed);
  const w2 = new Writable({ write(c, e, cb) { cb(); } });
  w2.on('error', (e) => console.log(14, e.name, e.code));
  w2.end('x');
  w2.write('y');
})();
"#,
    ),
    (
        "d0-builtin-stdout-backpressure-depth8",
        r#"console.log(1, process.stdout.writableLength, process.stdout.writableHighWaterMark, process.stdout.writableNeedDrain, process.stdout.writable);
const ev = [];
process.stdout.on('drain', () => ev.push('drain'));
const big = 'x'.repeat(65536);
const r1 = process.stdout.write(big + '\n');
const l1 = process.stdout.writableLength, d1 = process.stdout.writableNeedDrain;
const r2 = process.stdout.write('tail\n', () => ev.push('cb'));
const l2 = process.stdout.writableLength, d2 = process.stdout.writableNeedDrain;
process.nextTick(() => ev.push('tick'));
Promise.resolve().then(() => ev.push('micro'));
setTimeout(() => { console.log(2, r1, l1, d1, r2, l2, d2, ev.join(','), process.stdout.writableLength, process.stdout.writableNeedDrain); }, 20);
"#,
    ),
    (
        "d0-builtin-crypto-async-order-depth8",
        r#"const crypto = require('crypto');
const order = [];
process.nextTick(() => order.push('tick'));
Promise.resolve().then(() => order.push('micro'));
crypto.pbkdf2('pw', 'salt', 1, 16, 'sha256', (err, key) => order.push('pb:' + key.length));
crypto.scrypt('pw', 'salt', 16, { N: 16, r: 1, p: 1 }, (err, key) => order.push('sc:' + key.length));
crypto.hkdf('sha256', Buffer.from('k'), Buffer.from('s'), Buffer.from('i'), 16, (err, key) => order.push('hk:' + Buffer.from(key).length));
crypto.randomBytes(4, (err, buf) => order.push('rb:' + buf.length));
crypto.randomInt(1, 10, (err, n) => order.push('ri:' + (n >= 1 && n < 10)));
const buf = Buffer.alloc(4);
crypto.randomFill(buf, 0, 4, (err) => order.push('rf:' + buf.length));
setTimeout(() => { console.log(order.slice(0, 2).join(','), order.slice(2).sort().join(',')); }, 50);
"#,
    ),
    (
        "d0-builtin-readline-tty-worker-depth8",
        r#"const tty = require('tty');
console.log(1, tty.isatty(99), typeof tty.isatty, typeof tty.ReadStream, typeof tty.WriteStream);
const rl = require('readline');
console.log(2, typeof rl.createInterface, typeof rl.Interface, typeof rl.emitKeypressEvents, typeof rl.clearLine, typeof rl.cursorTo, typeof rl.moveCursor, typeof rl.clearScreenDown, typeof rl.promises.Interface);
const { EventEmitter } = require('events');
const ev = [];
const input = new EventEmitter(); input.resume = () => input; input.pause = () => input; input.setRawMode = () => {};
const output = new EventEmitter(); output.write = (s) => { ev.push('out:' + String(s)); return true; }; output.columns = 80; output.rows = 24;
const i = rl.createInterface({ input, output });
i.on('line', (l) => ev.push('line:' + l));
i.on('close', () => ev.push('close'));
i.question('Q? ', (a) => ev.push('ans:' + a));
i.write('hello\n');
i.close();
console.log(3, ev.join('|'));
const wt = require('worker_threads');
console.log(4, wt.isMainThread, wt.threadId, wt.workerData, wt.parentPort, typeof wt.Worker);
"#,
    ),
    (
        "d0-builtin-zlib-levels-strategy-dict-depth9",
        r#"const zlib = require('zlib');
const raw = Buffer.from('hello world hello world hello world hello world');
for (const lvl of [1, 2, 3, 4, 5]) {
  console.log('gz', lvl, zlib.gzipSync(raw, { level: lvl }).toString('hex'));
  console.log('df', lvl, zlib.deflateSync(raw, { level: lvl }).toString('hex'));
  console.log('dr', lvl, zlib.deflateRawSync(raw, { level: lvl }).toString('hex'));
}
for (const s of [0, 1, 2, 3, 4]) {
  console.log('st', s, zlib.deflateSync(raw, { strategy: s }).toString('hex'));
}
const dict = Buffer.from('hello world');
const dd = zlib.deflateSync(raw, { dictionary: dict });
console.log('dict-enc', dd.toString('hex'));
console.log('dict-dec', zlib.inflateSync(dd, { dictionary: dict }).toString());
const rawd = zlib.deflateRawSync(raw, { dictionary: dict });
console.log('rawd', rawd.toString('hex'), zlib.inflateRawSync(rawd, { dictionary: dict }).toString());
const show = (fn) => { try { const r = fn(); return 'ok:' + (Buffer.isBuffer(r) ? r.length : r); } catch (e) { return e.name + '|' + (e.code === undefined ? 'u' : e.code) + '|' + (e.errno === undefined ? 'u' : e.errno) + '|' + e.message; } };
console.log('nodict', show(() => zlib.inflateSync(dd)));
console.log('baddict', show(() => zlib.inflateSync(dd, { dictionary: Buffer.from('nope') })));
console.log('rawd-nodict', show(() => zlib.inflateRawSync(rawd)));
console.log('wb16', show(() => zlib.deflateSync(raw, { windowBits: 16 })));
console.log('wb7', show(() => zlib.deflateSync(raw, { windowBits: 7 })));
console.log('wbstr', show(() => zlib.deflateSync(raw, { windowBits: 'x' })));
console.log('strat99', show(() => zlib.deflateSync(raw, { strategy: 99 })));
console.log('stratstr', show(() => zlib.deflateSync(raw, { strategy: 'x' })));
console.log('lvlstr', show(() => zlib.gzipSync('x', { level: 'x' })));
console.log('lvl-2', show(() => zlib.gzipSync('x', { level: -2 })));
console.log('lvl-1.5', show(() => zlib.gzipSync('x', { level: -1.5 })));
console.log('lvlInf', show(() => zlib.gzipSync('x', { level: Infinity })));
console.log('dictstr', show(() => zlib.deflateSync(raw, { dictionary: 'x' })));
console.log('badinput', show(() => zlib.gzipSync(123)));
console.log('noinput', show(() => zlib.gzipSync()));
console.log('arrinput', show(() => zlib.gzipSync([1, 2, 3])));
console.log('fracend', show(() => zlib.gzipSync(raw, { level: 1.5, windowBits: 9.5, strategy: 0.5 }).length));
"#,
    ),
    (
        "d0-builtin-crypto-dh-validation-depth9",
        r#"const crypto = require('crypto');
const show = (fn) => { try { const r = fn(); return 'ok:' + (typeof r === 'object' && r && r.length !== undefined ? r.length : String(r)); } catch (e) { return e.name + '|' + (e.code === undefined ? 'u' : e.code) + '|' + e.message; } };
const p512 = crypto.createDiffieHellman(512).getPrime();
console.log('neg', show(() => crypto.createDiffieHellman(-1)));
console.log('zero', show(() => crypto.createDiffieHellman(0)));
console.log('small', show(() => crypto.createDiffieHellman(256)));
console.log('bigsize', show(() => crypto.createDiffieHellman(2 ** 40)).split('|').slice(0, 2).join('|'));
console.log('bool', show(() => crypto.createDiffieHellman(true)));
console.log('arr', show(() => crypto.createDiffieHellman([1, 2])));
for (const bits of [514, 515]) {
  const dh = crypto.createDiffieHellman(bits);
  console.log('bits', bits, dh.getPrime().length, dh.getGenerator().toString('hex'));
}
console.log('genneg', show(() => crypto.createDiffieHellman(p512, -1)));
console.log('genone', show(() => crypto.createDiffieHellman(p512, 1)));
console.log('genfrac', show(() => crypto.createDiffieHellman(p512, 2.5)));
console.log('geninf', show(() => crypto.createDiffieHellman(p512, Infinity)));
console.log('genzero', crypto.createDiffieHellman(p512, 0).getGenerator('hex'));
console.log('gennan', crypto.createDiffieHellman(p512, NaN).getGenerator('hex'));
console.log('genarr', show(() => crypto.createDiffieHellman(p512, [2])));
console.log('genbuf', crypto.createDiffieHellman(p512, Buffer.from([0xff])).getGenerator('hex'));
console.log('genstr', crypto.createDiffieHellman(p512, '0200').getGenerator('hex'));
console.log('freshpriv', show(() => crypto.createDiffieHellman(512).getPrivateKey()));
console.log('freshpub', show(() => crypto.createDiffieHellman(512).getPublicKey()));
const d = crypto.createDiffieHellman(512);
console.log('setzero', show(() => { d.setPrivateKey(Buffer.from([0])); return 'x'; }));
console.log('getafterzero', show(() => d.getPrivateKey()));
"#,
    ),
    (
        "d0-builtin-stdout-fd-tty-sync-depth9",
        r#"console.log(1, process.stdout.writableLength, process.stdout.writableHighWaterMark, process.stdout.writableNeedDrain, process.stdout.fd, process.stdout.writable);
console.log(2, process.stderr.fd, process.stderr.writable, process.stderr.readable, process.stdin.fd, process.stdin.readable, process.stdin.writable);
const ev = [];
process.stdout.on('drain', () => ev.push('drain'));
const r1 = process.stdout.write('hello\n');
console.log(3, r1, process.stdout.writableLength, process.stdout.writableNeedDrain);
const r2 = process.stdout.write('tail\n', () => ev.push('cb'));
process.nextTick(() => ev.push('tick'));
Promise.resolve().then(() => ev.push('micro'));
setTimeout(() => console.log(4, r2, process.stdout.writableLength, process.stdout.writableNeedDrain, ev.join(',')), 20);
"#,
    ),
    (
        "d0-builtin-stream-pipeline-listeners-depth9",
        r#"const { Readable, Writable, pipeline } = require('stream');
const counts = (s) => ['end', 'finish', 'error', 'close'].map((e) => e + ':' + s.listenerCount(e)).join(',');
(async () => {
  const src = Readable.from(['a', 'b']);
  const dst = new Writable({ write(c, e, cb) { cb(); } });
  await new Promise((res, rej) => pipeline(src, dst, (e) => e ? rej(e) : res()));
  console.log(1, counts(src), counts(dst));
  const src2 = Readable.from(['a']);
  const dst2 = new Writable({ write(c, e, cb) { cb(new Error('bad')); } });
  await new Promise((res) => pipeline(src2, dst2, () => res()));
  console.log(2, counts(src2), counts(dst2));
  const show = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.name + '|' + e.code; } };
  console.log(3, show(() => pipeline(src)), show(() => pipeline(() => {})), show(() => pipeline(src2, 123, () => {})), show(() => pipeline(src2, dst2, 5)));
})();
"#,
    ),
    (
        "d0-builtin-readline-async-iterator-depth9",
        r#"const rl = require('readline');
const { PassThrough } = require('stream');
(async () => {
  const input = new PassThrough();
  const output = new PassThrough();
  output.on('data', () => {});
  const i = rl.createInterface({ input, output });
  const ev = [];
  i.on('line', (l) => ev.push('line:' + l));
  i.write('one\ntwo\n');
  console.log(1, i.terminal, i.getPrompt(), JSON.stringify(i.line), i.cursor, typeof i[Symbol.asyncIterator]);
  console.log(2, ev.join('|'));
  const input2 = new PassThrough();
  const output2 = new PassThrough();
  const j = rl.createInterface({ input: input2, output: output2 });
  const got = [];
  const done = (async () => { for await (const l of j) got.push(l); })();
  input2.write('a\nb\n');
  input2.end();
  await done;
  console.log(3, got.join(','));
  const show = (fn) => { try { const r = fn(); return 'ok:' + String(r); } catch (e) { return e.name + '|' + e.code + '|' + e.message; } };
  console.log(4, show(() => rl.createInterface({ input: null })));
  console.log(5, show(() => rl.createInterface({})));
  console.log(6, show(() => rl.createInterface({ input: new PassThrough(), historySize: -1 })));
  console.log(7, rl.createInterface({ input: new PassThrough(), prompt: 5 }).getPrompt());
})();
"#,
    ),
    (
        "d0-builtin-util-events-crypto-edges-depth9",
        r#"const util = require('util');
const { addAbortListener } = require('events');
const crypto = require('crypto');
console.log(1, JSON.stringify(util.stripVTControlCharacters('\u001b[31mred\u001b[39m\u001b]0;title\u0007!')));
const show = (fn) => { try { const r = fn(); return 'ok:' + (Buffer.isBuffer(r) ? r.length : String(r)); } catch (e) { return e.name + '|' + (e.code === undefined ? 'u' : e.code); } };
console.log(2, show(() => util.styleText('red', 'x')));
console.log(3, show(() => util.styleText('nope', 'x')));
const c = new AbortController();
const ev = [];
const d = addAbortListener(c.signal, () => ev.push('a'));
c.abort();
console.log(4, ev.join(','), typeof d[Symbol.dispose]);
const c2 = new AbortController();
const ev2 = [];
const d2 = addAbortListener(c2.signal, () => ev2.push('a'));
d2[Symbol.dispose]();
c2.abort();
console.log(5, ev2.length);
console.log(6, show(() => crypto.timingSafeEqual(Buffer.from('a'), Buffer.from('ab'))));
console.log(7, crypto.hash('sha256', 'abc').toString('hex'));
"#,
    ),
];

#[test]
fn d0_builtin_cases_vs_node() {
    let node = node_bin();
    let Some(node_bin) = node else {
        eprintln!("node unavailable: D0 builtin comparison skipped");
        return;
    };
    let dir = std::env::temp_dir().join(format!("anagama-d0bi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut failures: Vec<String> = Vec::new();
    for (name, src) in D0_BUILTIN_CASES {
        let outcome = anagama_syntax::parse_source_with_path_keep_await(
            src,
            std::path::Path::new(&format!("{name}.cjs")),
        );
        let hard: Vec<_> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            failures.push(format!("{name}: parse {hard:?}"));
            continue;
        }
        let m = match anagama_lower_dyn::lower_dyn(&outcome.module) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("{name}: lower {e:?}"));
                continue;
            }
        };
        let mut vm = anagama_lower_dyn::DynVm::new(&m);
        let d0_out = match vm.call("main", &[]) {
            Ok(_) => vm.output.join("\n"),
            Err(e) => {
                failures.push(format!("{name}: run {e}"));
                continue;
            }
        };
        let f = dir.join(format!("{name}.cjs"));
        std::fs::write(&f, src).unwrap();
        let run = Command::new(&node_bin).arg(&f).output().unwrap();
        if !run.status.success() {
            failures.push(format!(
                "{name}: node {}",
                String::from_utf8_lossy(&run.stderr)
            ));
            continue;
        }
        let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
        if d0_out != node_out {
            failures.push(format!("{name}: d0={d0_out:?} node={node_out:?}"));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        failures.is_empty(),
        "D0 builtin cases must match node; failures={failures:?}"
    );
}

#[test]
fn d0_builtin_host_cases_vs_node() {
    let Some(node_bin) = node_bin() else {
        eprintln!("node unavailable: D0 host builtin comparison skipped");
        return;
    };
    let dir = std::env::temp_dir().join(format!("anagama-d0bih-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut failures: Vec<String> = Vec::new();
    for (name, src) in D0_HOST_CASES {
        let outcome = anagama_syntax::parse_source_with_path_keep_await(
            src,
            std::path::Path::new(&format!("{name}.cjs")),
        );
        let hard: Vec<_> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            failures.push(format!("{name}: parse {hard:?}"));
            continue;
        }
        let m = match anagama_lower_dyn::lower_dyn(&outcome.module) {
            Ok(m) => m,
            Err(e) => {
                failures.push(format!("{name}: lower {e:?}"));
                continue;
            }
        };
        let mut vm = anagama_lower_dyn::DynVm::new(&m)
            .with_host(Box::new(anagama_host::RealHost::allow_all()));
        let d0_out = match vm.call("main", &[]) {
            Ok(_) => vm.output.join("\n"),
            Err(e) => {
                failures.push(format!("{name}: run {e}"));
                continue;
            }
        };
        let f = dir.join(format!("{name}.cjs"));
        std::fs::write(&f, src).unwrap();
        let run = Command::new(&node_bin).arg(&f).output().unwrap();
        if !run.status.success() {
            failures.push(format!(
                "{name}: node {}",
                String::from_utf8_lossy(&run.stderr)
            ));
            continue;
        }
        let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
        if d0_out != node_out {
            failures.push(format!("{name}: d0={d0_out:?} node={node_out:?}"));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        failures.is_empty(),
        "D0 host builtin cases must match node; failures={failures:?}"
    );
}

type ModFile<'a> = (&'a str, &'a str);
type ModCase<'a> = (&'a str, &'a str, &'a [ModFile<'a>]);

#[test]
fn d0_module_interop_vs_node() {
    // Multi-file D0 module semantics compared line-for-line with the
    // host Node: CJS exports alias + module.exports replacement,
    // circular CJS, ESM re-exports and live import bindings, circular
    // ESM (hoisted function + TDZ), require(esm) namespace view, and
    // default/named/namespace import interop across ESM and CJS.
    let Some(node_bin) = node_bin() else {
        eprintln!("node unavailable: D0 module interop comparison skipped");
        return;
    };
    let cases: &[ModCase<'_>] = &[
        (
            "exports-replacement",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "const m = require('./a.cjs');\nconsole.log(Object.keys(m).join(','));\n",
                ),
                (
                    "a.cjs",
                    "exports.x = 1;\nmodule.exports = { y: 2 };\nexports.z = 3;\n",
                ),
            ],
        ),
        (
            "exports-chained-alias",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "const f = require('./a.cjs');\nconsole.log(typeof f, f(41), f.tag);\n",
                ),
                (
                    "a.cjs",
                    "exports = module.exports = function(x) { return x + 1; };\nmodule.exports.tag = 'T';\nconsole.log('alias', module.exports === exports, typeof exports, exports.tag);\n",
                ),
            ],
        ),
        (
            "cjs-circular",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "const a = require('./a.cjs');\nconsole.log(a.fromB, a.val);\n",
                ),
                (
                    "a.cjs",
                    "exports.val = 1;\nconst b = require('./b.cjs');\nexports.fromB = b.name;\nexports.val = 2;\n",
                ),
                (
                    "b.cjs",
                    "const a = require('./a.cjs');\nexports.name = 'b' + a.val;\n",
                ),
            ],
        ),
        (
            "esm-reexports-live",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "import { y, n, inc, ns } from './reexp.mjs';\nconsole.log(Object.keys(ns).sort().join(','));\nconsole.log(y, n, ns.x);\ninc();\nconsole.log(n);\n",
                ),
                (
                    "dep.mjs",
                    "export let n = 1;\nexport function inc() { n++; }\nexport const x = 10;\n",
                ),
                (
                    "reexp.mjs",
                    "export { x as y, n } from './dep.mjs';\nexport * from './dep.mjs';\nexport * as ns from './dep.mjs';\n",
                ),
            ],
        ),
        (
            "esm-circular",
            "main.mjs",
            &[
                ("main.mjs", "import './a.mjs';\n"),
                (
                    "a.mjs",
                    "import { b } from './b.mjs';\nexport function fa() { return 'a'; }\nexport const av = 'av';\nconsole.log('a sees', b);\n",
                ),
                (
                    "b.mjs",
                    "import { fa, av } from './a.mjs';\nconsole.log('b sees fa', typeof fa, 'av', (() => { try { return av; } catch (e) { return e.name; } })());\nexport const b = 'b';\n",
                ),
            ],
        ),
        (
            "require-esm-live",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "const d = require('./dep.mjs');\nconsole.log(Object.keys(d).join(','));\nconsole.log(d.n); d.inc(); console.log(d.n);\nconst e = require('./def.mjs');\nconsole.log(Object.keys(e).join(','));\nconsole.log(e.default);\n",
                ),
                (
                    "dep.mjs",
                    "export let n = 1;\nexport function inc() { n++; }\nexport const x = 10;\n",
                ),
                ("def.mjs", "export default 42;\n"),
            ],
        ),
        (
            "import-interop",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "import triple, { a } from './cjs.cjs';\nimport def, { x } from './esm.mjs';\nimport * as ns from './esm.mjs';\nconsole.log(triple(41), a, def, x, Object.keys(ns).join(','));\n",
                ),
                (
                    "cjs.cjs",
                    "module.exports = function(x) { return x + 1; };\nmodule.exports.a = 5;\n",
                ),
                (
                    "esm.mjs",
                    "export default 7;\nexport let x = 2;\nexport function bump() { x++; }\n",
                ),
            ],
        ),
        (
            "export-star-and-default",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "import def, * as ns from './a.mjs';\nimport { x, g } from './b.mjs';\nconsole.log(def(), ns.x, ns.g(), x, g(), Object.keys(ns).sort().join(','));\n",
                ),
                (
                    "a.mjs",
                    "export * from './b.mjs';\nexport default function f() { return 'F'; }\n",
                ),
                (
                    "b.mjs",
                    "export const x = 1;\nexport function g() { return x + 1; }\n",
                ),
            ],
        ),
        (
            "tla-entry",
            "main.mjs",
            &[(
                "main.mjs",
                "console.log('start');\nconst v = await Promise.resolve(41);\nconsole.log('await', v + 1);\n",
            )],
        ),
        (
            "tla-import",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "import { x } from './dep.mjs';\nconsole.log('main', x);\n",
                ),
                (
                    "dep.mjs",
                    "console.log('dep-start');\nexport const x = await Promise.resolve(5);\nconsole.log('dep-end');\n",
                ),
            ],
        ),
        (
            "tla-require-error",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "try { require('./tla.mjs'); } catch (e) { console.log(e.name, e.code); }\n",
                ),
                ("tla.mjs", "export const x = await Promise.resolve(1);\n"),
            ],
        ),
        (
            "import-meta",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "const m = import.meta;\nconsole.log(Object.keys(m).join(','));\nconsole.log(Object.getPrototypeOf(m) === null, m === import.meta);\nconsole.log(typeof m.url, m.url.startsWith('file://'), m.url === 'file://' + m.filename);\nconsole.log(m.filename.endsWith('/main.mjs'), m.dirname === m.filename.slice(0, -9));\nconsole.log(m.main, m.resolve('./dep.mjs').endsWith('/dep.mjs'));\nimport { depMain, depUrl } from './dep.mjs';\nconsole.log(depMain, depUrl.endsWith('/dep.mjs'));\n",
                ),
                (
                    "dep.mjs",
                    "export const depMain = import.meta.main;\nexport const depUrl = import.meta.url;\n",
                ),
            ],
        ),
        (
            "new-target",
            "main.mjs",
            &[(
                "main.mjs",
                "function F() { console.log('F', new.target === undefined ? 'undefined' : new.target.name); }\nF();\nnew F();\nconst C = function () { const f = () => new.target; return f(); };\nconsole.log('arrow', new C() === C);\nclass A { constructor() { console.log('A', new.target.name); } }\nclass B extends A { constructor() { super(); console.log('B', new.target.name); } }\nnew B();\nclass G {}\nReflect.construct(A, [], G);\nconst Bound = F.bind(null);\nnew Bound();\n",
            )],
        ),
        (
            "dynamic-import-order",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('a');\nPromise.resolve().then(() => console.log('p0'));\nimport('./sync.mjs').then((m) => console.log('then-sync', m.x));\nimport('./tla.mjs').then((m) => console.log('then-tla', m.x));\nPromise.resolve().then(() => console.log('p1'));\nconsole.log('b');\n",
                ),
                ("sync.mjs", "console.log('dep-sync'); export const x = 1;\n"),
                (
                    "tla.mjs",
                    "console.log('dep-tla-start');\nexport const x = await Promise.resolve(5);\nconsole.log('dep-tla-end');\n",
                ),
            ],
        ),
        (
            "dynamic-import-two-tla",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('a');\nimport('./t1.mjs').then((m) => console.log('then-t1', m.x));\nimport('./t2.mjs').then((m) => console.log('then-t2', m.x));\nPromise.resolve().then(() => console.log('p1'));\nPromise.resolve().then(() => console.log('p2'));\nconsole.log('b');\n",
                ),
                (
                    "t1.mjs",
                    "console.log('t1-start');\nexport const x = await Promise.resolve(1);\nconsole.log('t1-end');\n",
                ),
                (
                    "t2.mjs",
                    "console.log('t2-start');\nexport const x = await Promise.resolve(2);\nconsole.log('t2-end');\n",
                ),
            ],
        ),
        (
            "dynamic-import-same-tla",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('a');\nimport('./tla.mjs').then((m) => console.log('then1', m.x));\nimport('./tla.mjs').then((m) => console.log('then2', m.x));\nPromise.resolve().then(() => console.log('p1'));\nPromise.resolve().then(() => console.log('p2'));\nconsole.log('b');\n",
                ),
                (
                    "tla.mjs",
                    "console.log('tla-start');\nexport const x = await Promise.resolve(5);\nconsole.log('tla-end');\n",
                ),
            ],
        ),
        (
            "dynamic-import-static-tla-dep",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('a');\nimport('./a.mjs').then((m) => console.log('then-a', m.y));\nPromise.resolve().then(() => console.log('p1')).then(() => console.log('p2')).then(() => console.log('p3'));\nconsole.log('b');\n",
                ),
                (
                    "a.mjs",
                    "import { x } from './b.mjs';\nconsole.log('a-body', x);\nexport const y = x + 1;\n",
                ),
                (
                    "b.mjs",
                    "console.log('b-start');\nexport const x = await Promise.resolve(5);\nconsole.log('b-end');\n",
                ),
            ],
        ),
        (
            "dynamic-import-static-tla-dep-concurrent",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('a');\nimport('./a.mjs').then((m) => console.log('then1', m.y));\nimport('./a.mjs').then((m) => console.log('then2', m.y));\nPromise.resolve().then(() => console.log('p1'));\nPromise.resolve().then(() => console.log('p2'));\nconsole.log('b');\n",
                ),
                (
                    "a.mjs",
                    "import { x } from './b.mjs';\nconsole.log('a-body', x);\nexport const y = x + 1;\n",
                ),
                (
                    "b.mjs",
                    "console.log('b-start');\nexport const x = await Promise.resolve(5);\nconsole.log('b-end');\n",
                ),
            ],
        ),
        (
            "require-transitive-tla",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "try { require('./a.mjs'); } catch (e) { console.log(e.name, e.code); }\nconsole.log('after');\n",
                ),
                (
                    "a.mjs",
                    "import { x } from './b.mjs';\nconsole.log('a', x);\nexport const y = 1;\n",
                ),
                (
                    "b.mjs",
                    "console.log('b');\nexport const x = await Promise.resolve(5);\n",
                ),
            ],
        ),
        (
            "import-meta-resolve-exports",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log(import.meta.resolve('pexp').endsWith('/node_modules/pexp/esm.mjs'));\nconsole.log(import.meta.resolve('pexp/sub').endsWith('/node_modules/pexp/lib/sub.mjs'));\ntry { import.meta.resolve('pexp/nope'); } catch (e) { console.log(e.code); }\ntry { import.meta.resolve('missing-pkg'); } catch (e) { console.log(e.code); }\nconsole.log(import.meta.resolve('node:fs'));\n",
                ),
                (
                    "node_modules/pexp/package.json",
                    "{\"name\":\"pexp\",\"exports\":{\".\":{\"import\":\"./esm.mjs\",\"require\":\"./cjs.cjs\"},\"./sub\":\"./lib/sub.mjs\"}}\n",
                ),
                ("node_modules/pexp/esm.mjs", "export const a = 1;\n"),
                ("node_modules/pexp/cjs.cjs", "module.exports = 1;\n"),
                ("node_modules/pexp/lib/sub.mjs", "export const a = 2;\n"),
            ],
        ),
        (
            "import-meta-resolve-imports",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log(import.meta.resolve('#dep').endsWith('/dep.mjs'));\nconsole.log(import.meta.resolve('#lib/x').endsWith('/lib/x.mjs'));\nconsole.log(import.meta.resolve('#bare').endsWith('/node_modules/pext/main.js'));\nconsole.log(import.meta.resolve('pext/sub').endsWith('/node_modules/pext/sub'));\nconsole.log(import.meta.resolve('pexp/missing').endsWith('/node_modules/pexp/missing.mjs'));\ntry { import.meta.resolve('#nope'); } catch (e) { console.log(e.code); }\ntry { import.meta.resolve('pexp/nope'); } catch (e) { console.log(e.code); }\n",
                ),
                (
                    "package.json",
                    "{\"name\":\"mroot\",\"type\":\"module\",\"imports\":{\"#dep\":\"./dep.mjs\",\"#lib/*\":\"./lib/*.mjs\",\"#bare\":\"pext\"}}\n",
                ),
                ("dep.mjs", "export const a = 1;\n"),
                ("lib/x.mjs", "export const b = 2;\n"),
                (
                    "node_modules/pext/package.json",
                    "{\"name\":\"pext\",\"main\":\"main.js\"}\n",
                ),
                ("node_modules/pext/main.js", "module.exports = 3;\n"),
                ("node_modules/pext/sub.js", "module.exports = 4;\n"),
                (
                    "node_modules/pexp/package.json",
                    "{\"name\":\"pexp\",\"exports\":{\"./missing\":\"./missing.mjs\"}}\n",
                ),
            ],
        ),
        (
            "import-hoist-order",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "import './a.mjs';\nconsole.log('body1');\nimport './b.mjs';\nconsole.log('body2');\n",
                ),
                (
                    "a.mjs",
                    "console.log('a');\nimport './c.mjs';\nconsole.log('a-end');\n",
                ),
                ("b.mjs", "console.log('b');\n"),
                ("c.mjs", "console.log('c');\n"),
            ],
        ),
        (
            "async-cycle-deferred-static",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('start');\nimport('./a.mjs').then((m) => console.log('then', m.a));\n",
                ),
                (
                    "a.mjs",
                    "import { b } from './b.mjs';\nconsole.log('a-body', b);\nexport const a = 'a';\n",
                ),
                (
                    "b.mjs",
                    "export const b = await Promise.resolve('b');\nconsole.log('b-body');\n",
                ),
            ],
        ),
        (
            "async-cycle-tdz",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('start');\nimport('./a.mjs').then((m) => console.log('then', m.a));\n",
                ),
                (
                    "a.mjs",
                    "import { b } from './b.mjs';\nexport const a = await Promise.resolve('a');\nconsole.log('a-body', b);\nexport const aa = 1;\n",
                ),
                (
                    "b.mjs",
                    "import { a } from './a.mjs';\nexport const b = await Promise.resolve('b');\nconsole.log('b-body', (() => { try { return a; } catch (e) { return e.name; } })());\n",
                ),
            ],
        ),
        (
            "require-esm-type-module",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "const m = require('./pkg/main.js');\nconsole.log(Object.keys(m).join(','), m.default, m.x);\nconsole.log(Object.getPrototypeOf(m) === null, Object.isExtensible(m), Object.prototype.toString.call(m));\nconsole.log(require('./pkg/main.js') === m);\nconst r = require('./pkg/nodef.js');\nconsole.log(Object.keys(r).join(','), Object.getPrototypeOf(r) === null, Object.isExtensible(r));\n",
                ),
                ("pkg/package.json", "{\"type\":\"module\"}\n"),
                ("pkg/main.js", "export default 7;\nexport const x = 8;\n"),
                ("pkg/nodef.js", "export const y = 9;\n"),
            ],
        ),
        (
            "require-esm-cycle",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "try { require('./a.mjs'); } catch (e) { console.log(e.code); }\nconsole.log('after');\n",
                ),
                (
                    "a.mjs",
                    "import b from './b.cjs';\nexport const x = 'x' + b.y;\n",
                ),
                ("b.cjs", "const a = require('./a.mjs');\nexports.y = 'y';\n"),
            ],
        ),
        (
            "module-namespace-shape",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "import * as e from './e.mjs';\nconst c = await import('./c.cjs');\nconsole.log(Object.prototype.toString.call(e), Object.prototype.toString.call(c));\nconsole.log(Object.getPrototypeOf(e) === null, Object.isExtensible(e));\nconsole.log(Object.getPrototypeOf(c) === null, Object.isExtensible(c));\nconsole.log(Object.keys(e).join(','), Object.keys(c).join(','));\n",
                ),
                ("e.mjs", "export const x = 1;\n"),
                ("c.cjs", "module.exports = { a: 2 };\n"),
            ],
        ),
        (
            "async-cycle-hoisted-fn",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('start');\nimport('./a.mjs').then(function (m) { console.log('then', m.a, m.fa()); });\n",
                ),
                (
                    "a.mjs",
                    "import { b } from './b.mjs';\nconsole.log('a-body', typeof b);\nexport const a = 'a';\nexport function fa() { return 'fa'; }\n",
                ),
                (
                    "b.mjs",
                    "import { a, fa } from './a.mjs';\nconsole.log('b-body', typeof fa, (() => { try { return a; } catch (e) { return e.name; } })());\nexport const b = await Promise.resolve('b');\nconsole.log('b-after');\n",
                ),
            ],
        ),
        (
            "async-cycle-concurrent-imports",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('start');\nimport('./a.mjs').then(function (m) { console.log('t1', m.a, m.b, Object.keys(m).join(',')); });\nimport('./b.mjs').then(function (m) { console.log('t2', m.a, m.b, Object.keys(m).join(',')); });\n",
                ),
                (
                    "a.mjs",
                    "import { b } from './b.mjs';\nexport const a = 'a';\nexport const fromB = b;\n",
                ),
                (
                    "b.mjs",
                    "import { a } from './a.mjs';\nexport const b = await Promise.resolve('b');\nexport const fromA = (() => { try { return a; } catch (e) { return e.name; } })();\n",
                ),
            ],
        ),
        (
            "require-esm-tla-after-import",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "import('./tla.mjs').then(function (m) {\n  console.log('imported', m.x);\n  try { const r = require('./tla.mjs'); console.log('required', r.x); }\n  catch (e) { console.log('ERR', e.name, e.code); }\n});\n",
                ),
                ("tla.mjs", "export const x = await Promise.resolve(5);\n"),
            ],
        ),
        (
            "require-esm-tla-graph-after-import",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "import('./b.mjs').then(function () {\n  import('./a.mjs').then(function (m) {\n    console.log('imported', m.y);\n    try { require('./a.mjs'); console.log('ok'); } catch (e) { console.log('ERR', e.name, e.code); }\n  });\n});\n",
                ),
                ("b.mjs", "export const x = await Promise.resolve(5);\n"),
                (
                    "a.mjs",
                    "import { x } from './b.mjs';\nexport const y = x + 1;\n",
                ),
            ],
        ),
        (
            "namespace-descriptors",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    "const d = require('./dep.mjs');\nconsole.log('keys', Object.keys(d).join(','));\nconst desc = Object.getOwnPropertyDescriptor(d, 'n');\nconsole.log('desc', desc.value, desc.writable, desc.enumerable, desc.configurable, 'get' in desc);\ntry { Object.defineProperty(d, 'n', { value: 9 }); console.log('define ok'); } catch (e) { console.log('define', e.name); }\nconsole.log('reflect', Reflect.defineProperty(d, 'n', { value: 9 }));\nconsole.log('n', d.n);\nconsole.log('tag', String(Object.getOwnPropertyDescriptor(d, Symbol.toStringTag).value));\nimport('./dep.mjs').then(function (ns) {\n  const nd = Object.getOwnPropertyDescriptor(ns, 'n');\n  console.log('ns', nd.value, nd.writable, nd.enumerable, nd.configurable, 'get' in nd);\n  try { ns.n = 5; console.log('ns assign ok'); } catch (e) { console.log('ns assign', e.name); }\n  ns.inc(); console.log('live', ns.n);\n});\n",
                ),
                (
                    "dep.mjs",
                    "export let n = 1;\nexport function inc() { n++; }\nexport default 42;\n",
                ),
            ],
        ),
        (
            "import-meta-resolve-edges",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('legacy', import.meta.resolve('legacy').endsWith('/node_modules/legacy/index.js'));\nconsole.log('legacy-sub', import.meta.resolve('legacy/sub').endsWith('/node_modules/legacy/sub'));\nconsole.log('legacy-dir', import.meta.resolve('legacy/').endsWith('/node_modules/legacy/'));\nconsole.log('dirtarget', import.meta.resolve('dirtarget/lib').endsWith('/node_modules/dirtarget/lib/'));\nconsole.log('pat-a', import.meta.resolve('pat/a').endsWith('/node_modules/pat/sub/a.mjs'));\nconsole.log('pat-missing', import.meta.resolve('pat/missing').endsWith('/node_modules/pat/sub/missing.mjs'));\ntry { import.meta.resolve('bad/x'); } catch (e) { console.log('bad-x', e.code); }\ntry { import.meta.resolve('bad/y'); } catch (e) { console.log('bad-y', e.code); }\n",
                ),
                ("package.json", "{\"name\":\"mroot\",\"type\":\"module\"}\n"),
                ("node_modules/legacy/index.js", "export const a = 1;\n"),
                (
                    "node_modules/dirtarget/package.json",
                    "{\"name\":\"dirtarget\",\"exports\":{\"./lib\":\"./lib/\"}}\n",
                ),
                ("node_modules/dirtarget/lib/x.mjs", "export const a = 1;\n"),
                (
                    "node_modules/bad/package.json",
                    "{\"name\":\"bad\",\"exports\":{\"./x\":\"/abs.mjs\",\"./y\":\"../up.mjs\"}}\n",
                ),
                (
                    "node_modules/pat/package.json",
                    "{\"name\":\"pat\",\"exports\":{\"./*\":\"./sub/*.mjs\"}}\n",
                ),
                ("node_modules/pat/sub/a.mjs", "export const a = 1;\n"),
            ],
        ),
        (
            "dynamic-import-never-settles",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('before');\nimport('./never.mjs').then(function () { console.log('then'); });\nconsole.log('after');\n",
                ),
                (
                    "never.mjs",
                    "console.log('never-start');\nexport const x = await new Promise(() => {});\nconsole.log('never-end');\n",
                ),
            ],
        ),
        (
            "reexport-live-cycle",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    "console.log('start');\nimport('./a.mjs').then(function (m) {\n  console.log('keys', Object.keys(m).join(','));\n  console.log('vals', m.n, m.fromB);\n  m.set(7);\n  console.log('live', m.n, m.alias);\n});\n",
                ),
                (
                    "a.mjs",
                    "export { n, set, alias } from './b.mjs';\nexport { b as fromB } from './b.mjs';\nconsole.log('a-body');\n",
                ),
                (
                    "b.mjs",
                    "export let n = 1;\nexport function set(v) { n = v; }\nexport { n as alias };\nexport const b = await Promise.resolve('b');\nconsole.log('b-body');\n",
                ),
            ],
        ),
        (
            "q13-m01-live-binding-order",
            "main.mjs",
            &[
                (
                    "a.mjs",
                    r##"export let x = 1;
export { x as default };
export function bump() { x += 10; }
export { y as z } from './b.mjs';
import * as ns from './b.mjs';
export { ns };
console.log('a-body', ns.y);
"##,
                ),
                (
                    "b.mjs",
                    r##"export default 'B';
export const y = 2;
export const z = 3;
export * as ns from './a.mjs';
console.log('b-body');
"##,
                ),
                (
                    "main.mjs",
                    r##"import * as ns from './a.mjs';
import def, { x, bump } from './a.mjs';
console.log('init', def, x, ns.x);
bump();
console.log('after', def, x, ns.x);
console.log(Object.keys(ns).sort().join(','));
const d2 = await import('./b.mjs');
console.log('dyn', d2.default, d2.y, d2.ns.x);
"##,
                ),
            ],
        ),
        (
            "q13-m02-export-star-ambiguity",
            "main.mjs",
            &[
                (
                    "a.mjs",
                    r##"export const one = 'a-one';
export const dup = 'a-dup';
export const onlyA = 'A';
export const fromA = 'a';
"##,
                ),
                (
                    "b.mjs",
                    r##"export default 'b-def';
export const dup = 'b-dup';
export const onlyB = 'B';
export const fromB = 'b';
"##,
                ),
                (
                    "hub.mjs",
                    r##"export * from './a.mjs';
export * from './b.mjs';
export { dup as pick } from './b.mjs';
export const local = 'L';
console.log('hub-body');
"##,
                ),
                (
                    "main.mjs",
                    r##"import * as ns from './hub.mjs';
console.log(Object.keys(ns).sort().join(','));
console.log(ns.one, ns.onlyA, ns.onlyB, ns.pick, ns.default);
console.log(ns.fromA === 'a', ns.fromB === 'b');
"##,
                ),
            ],
        ),
        (
            "q13-m03-dynamic-import-identity",
            "main.mjs",
            &[
                (
                    "fail.mjs",
                    r##"export const v = await Promise.reject(new Error('nope'));
console.log('fail-never');
"##,
                ),
                (
                    "main.mjs",
                    r##"console.log('start');
const p1 = import('./shared.mjs');
const p2 = import('./shared.mjs');
console.log('same', p1 === p2);
const [m1, m2] = await Promise.all([p1, p2]);
console.log('ident', m1 === m2, m1.count, Object.keys(m1).join(','));
import('./tla.mjs').then((m) => console.log('ok', m.v));
import('./fail.mjs').then(() => console.log('no'), (e) => console.log('err', e.message));
await Promise.resolve();
console.log('tick');
"##,
                ),
                (
                    "shared.mjs",
                    r##"globalThis.evals = (globalThis.evals || 0) + 1;
console.log('eval-shared', globalThis.evals);
export let count = 0;
count++;
"##,
                ),
                (
                    "tla.mjs",
                    r##"console.log('tla-start');
export const v = await Promise.resolve(41);
console.log('tla-end');
"##,
                ),
            ],
        ),
        (
            "q13-m04-import-cjs-interop",
            "main.mjs",
            &[
                (
                    "c.cjs",
                    r##"exports.named = 1;
exports.other = 'o';
module.exports.extra = true;
console.log('cjs-body');
"##,
                ),
                (
                    "main.mjs",
                    r##"import def, { named, other } from './c.cjs';
import * as ns from './c.cjs';
console.log(typeof def, def.named, named, other);
console.log(Object.keys(ns).sort().join(','));
console.log(ns.default === def, ns.named === named);
const dyn = await import('./c.cjs');
console.log(dyn.default === def, dyn.named);
"##,
                ),
            ],
        ),
        (
            "q13-m05-hoist-tdz",
            "main.mjs",
            &[
                (
                    "a.mjs",
                    r##"console.log('a-body');
export function f() { return 'f'; }
export let value = 1;
export function setup() { value = 42; }
export function get() { return value; }
"##,
                ),
                (
                    "b.mjs",
                    r##"import { f, value } from './a.mjs';
console.log('b-sees', f(), value);
"##,
                ),
                (
                    "main.mjs",
                    r##"import { f, setup, get } from './a.mjs';
console.log('imported', f(), typeof setup);
setup();
console.log('get', get());
import './b.mjs';
console.log('main-body');
"##,
                ),
            ],
        ),
        (
            "q13-m06-reexport-default",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    r##"import d, { a, renamed } from './re.mjs';
import * as ns from './re.mjs';
console.log(d, a, renamed, Object.keys(ns).sort().join(','));
console.log(ns.default === d, ns.a === a);
"##,
                ),
                (
                    "orig.mjs",
                    r##"export default 'D';
export const def = 'A';
export const b = 'B';
"##,
                ),
                (
                    "re.mjs",
                    r##"export { default } from './orig.mjs';
export { def as a, b as renamed } from './orig.mjs';
export * as ns from './orig.mjs';
"##,
                ),
            ],
        ),
        (
            "export-star-ambiguous",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    r#"import * as ns from './re.mjs';
console.log(Object.keys(ns).sort().join(','));
console.log('x' in ns);
"#,
                ),
                (
                    "a.mjs",
                    r#"export const x = 1; export const a = 'A';
"#,
                ),
                (
                    "b.mjs",
                    r#"export const x = 2; export const b = 'B';
"#,
                ),
                (
                    "re.mjs",
                    r#"export * from './a.mjs';
export * from './b.mjs';
"#,
                ),
            ],
        ),
        (
            "cjs-static-named-imports",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    r#"import { a, b } from './c.cjs';
import def from './c.cjs';
console.log(a, b, JSON.stringify(def));
"#,
                ),
                (
                    "c.cjs",
                    r#"exports.a = 1;
exports.b = 2;
"#,
                ),
            ],
        ),
        (
            "default-fn-decl-name",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    r#"import f, { n } from './d.mjs';
console.log(f.name, f(), n);
"#,
                ),
                (
                    "d.mjs",
                    r#"export default function named() { return 'named'; }
export const n = 3;
"#,
                ),
            ],
        ),
        (
            "export-star-explicit-shadow",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    r#"import * as ns from './re.mjs';
console.log(Object.keys(ns).sort().join(','), ns.x, ns.y);
"#,
                ),
                (
                    "a.mjs",
                    r#"export const x = 1; export const y = 'a';
"#,
                ),
                (
                    "b.mjs",
                    r#"export const x = 2; export const z = 'b';
"#,
                ),
                (
                    "re.mjs",
                    r#"export * from './a.mjs';
export * from './b.mjs';
export const x = 'own';
"#,
                ),
            ],
        ),
        (
            "cjs-primitive-namespace",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    r#"import * as ns from './c.cjs';
import def from './c.cjs';
console.log(typeof ns.default, ns.default === def, def);
"#,
                ),
                (
                    "c.cjs",
                    r#"module.exports = 5;
"#,
                ),
            ],
        ),
        (
            "pkg-type-commonjs",
            "main.mjs",
            &[
                (
                    "main.mjs",
                    r#"import d, { a } from './m.js';
console.log(d, a);
"#,
                ),
                (
                    "package.json",
                    r#"{"type":"commonjs"}
"#,
                ),
                (
                    "m.js",
                    r#"exports.a = 7;
"#,
                ),
            ],
        ),
        (
            "cjs-cache-export-alias",
            "main.cjs",
            &[
                (
                    "main.cjs",
                    r#"const a = require('./a.cjs');
const b = require('./a.cjs');
console.log(a === b, a.count);
a.inc();
console.log(require('./a.cjs').count, b.count);
const e = require('./esm.mjs');
console.log(Object.keys(e).sort().join(','), e.default, e.x, e.y);
"#,
                ),
                (
                    "a.cjs",
                    r#"exports.count = 0;
exports.inc = function () { exports.count++; };
"#,
                ),
                (
                    "esm.mjs",
                    r#"export default 7;
export let x = 1;
export { x as y };
"#,
                ),
            ],
        ),
    ];
    let dir = std::env::temp_dir().join(format!("anagama-d0-mod-{}", std::process::id()));
    for (name, entry, files) in cases {
        let cdir = dir.join(name);
        std::fs::create_dir_all(&cdir).unwrap();
        let mut host = anagama_host::SimHost::new(0);
        for (rel, src) in files.iter() {
            let fpath = cdir.join(rel);
            if let Some(parent) = fpath.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(fpath, src).unwrap();
            let vpath = format!("/modtest/{rel}");
            host = host.with_file(&vpath, src);
        }
        let entry_src = files.iter().find(|(r, _)| r == entry).unwrap().1;
        let outcome = anagama_syntax::parse_source_with_path_keep_await(
            entry_src,
            std::path::Path::new(entry),
        );
        let hard: Vec<_> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{name}: parse {hard:?}");
        let m = anagama_lower_dyn::lower_dyn(&outcome.module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let mut vm = anagama_lower_dyn::DynVm::new(&m)
            .with_host(Box::new(host))
            .with_base_dir(std::path::PathBuf::from("/modtest"));
        vm.call("main", &[])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let d0_out = vm.output.join("\n");
        let run = Command::new(&node_bin)
            .arg(cdir.join(entry))
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{name}: node {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
        assert_eq!(d0_out, node_out, "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_entry_tla_rejection_vs_node() {
    // A rejected entry-module top-level-await promise must surface like
    // Node's unhandled rejection (nonzero exit + error), not be swallowed.
    let Some(node_bin) = node_bin() else {
        eprintln!("node unavailable: entry TLA rejection comparison skipped");
        return;
    };
    let src =
        "console.log('before');\nawait Promise.reject(new Error('boom'));\nconsole.log('after');\n";
    let outcome =
        anagama_syntax::parse_source_with_path_keep_await(src, std::path::Path::new("main.mjs"));
    let hard: Vec<_> = outcome
        .errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .collect();
    assert!(hard.is_empty(), "parse {hard:?}");
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let mut vm = anagama_lower_dyn::DynVm::new(&m);
    let err = vm
        .call("main", &[])
        .expect_err("rejected entry TLA promise must surface");
    assert!(err.contains("Error: boom"), "{err}");
    let d0_out = vm.output.join("\n");

    let dir = std::env::temp_dir().join(format!("anagama-d0-tla-rej-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("main.mjs");
    std::fs::write(&f, src).unwrap();
    let run = Command::new(&node_bin).arg(&f).output().unwrap();
    assert!(!run.status.success(), "node should exit nonzero");
    let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
    let node_err = String::from_utf8_lossy(&run.stderr);
    assert!(node_err.contains("Error: boom"), "node stderr: {node_err}");
    assert_eq!(d0_out, node_out);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_entry_tla_never_settles_vs_node() {
    // Node exits with code 13 and prints the pre-await output when the
    // entry top-level await never settles; D0 raises an explicit Err
    // and keeps the same stdout.
    let Some(node_bin) = node_bin() else {
        eprintln!("node unavailable: entry TLA never-settles comparison skipped");
        return;
    };
    let src = "console.log('start');\nawait new Promise(() => {});\nconsole.log('end');\n";
    let outcome =
        anagama_syntax::parse_source_with_path_keep_await(src, std::path::Path::new("main.mjs"));
    let hard: Vec<_> = outcome
        .errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .collect();
    assert!(hard.is_empty(), "parse {hard:?}");
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let mut vm = anagama_lower_dyn::DynVm::new(&m);
    let err = vm
        .call("main", &[])
        .expect_err("never-settling entry TLA must surface");
    assert!(err.contains("did not settle"), "{err}");
    let d0_out = vm.output.join("\n");

    let dir = std::env::temp_dir().join(format!("anagama-d0-tla-never-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("main.mjs");
    std::fs::write(&f, src).unwrap();
    let run = Command::new(&node_bin).arg(&f).output().unwrap();
    assert_eq!(run.status.code(), Some(13), "node unsettled TLA exit");
    let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
    assert_eq!(d0_out, node_out);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_static_tla_never_settles_vs_node() {
    // A statically imported module whose top-level await never settles:
    // Node exits with code 13 and keeps the pre-await stdout; D0 raises an
    // explicit Err (drain_jobs empties the queue, the entry promise stays
    // pending) and never hangs. This is the documented trade (Node's
    // process-level unsettled-TLA exit cannot be represented as a value).
    let Some(node_bin) = node_bin() else {
        eprintln!("node unavailable: static TLA never-settles comparison skipped");
        return;
    };
    let main_src = "import { x } from './dep.mjs';\nconsole.log('main', x);\n";
    let dep_src = "console.log('dep-start');\nexport const x = await new Promise(() => {});\nconsole.log('dep-end');\n";
    let outcome = anagama_syntax::parse_source_with_path_keep_await(
        main_src,
        std::path::Path::new("/modtest/main.mjs"),
    );
    let hard: Vec<_> = outcome
        .errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .collect();
    assert!(hard.is_empty(), "parse {hard:?}");
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let host = anagama_host::SimHost::new(0).with_file("/modtest/dep.mjs", dep_src);
    let mut vm = anagama_lower_dyn::DynVm::new(&m)
        .with_host(Box::new(host))
        .with_base_dir(std::path::PathBuf::from("/modtest"));
    let err = vm
        .call("main", &[])
        .expect_err("never-settling static TLA must surface");
    assert!(err.contains("did not settle"), "{err}");
    let d0_out = vm.output.join("\n");

    let dir = std::env::temp_dir().join(format!("anagama-d0-tla-static-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.mjs"), main_src).unwrap();
    std::fs::write(dir.join("dep.mjs"), dep_src).unwrap();
    let run = Command::new(&node_bin)
        .arg(dir.join("main.mjs"))
        .output()
        .unwrap();
    assert_eq!(
        run.status.code(),
        Some(13),
        "node unsettled static TLA exit"
    );
    let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
    assert_eq!(d0_out, node_out);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_runtime_edges_vs_node() {
    let node = node_bin();
    let Some(node_bin) = node else {
        eprintln!("node unavailable: D0 runtime edge comparison skipped");
        return;
    };
    let dir = std::env::temp_dir().join(format!("anagama-d0edge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src) in D0_RUNTIME_EDGE_CASES {
        let outcome = anagama_syntax::parse_source_with_path_keep_await(
            src,
            std::path::Path::new(&format!("{name}.mjs")),
        );
        let hard: Vec<_> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{name}: parse {hard:?}");
        let m = anagama_lower_dyn::lower_dyn(&outcome.module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let mut vm = anagama_lower_dyn::DynVm::new(&m);
        vm.call("main", &[])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let d0_out = vm.output.join("\n");
        let f = dir.join(format!("{name}.mjs"));
        std::fs::write(&f, src).unwrap();
        let run = Command::new(&node_bin).arg(&f).output().unwrap();
        assert!(
            run.status.success(),
            "{name}: node {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
        assert_eq!(d0_out, node_out, "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_subset_vs_node() {
    let node = node_bin();
    let Some(node_bin) = node else {
        eprintln!(
            "node unavailable: D0-vs-Node comparison skipped (D0 self-consistency still checked)"
        );
        return;
    };
    let dir = std::env::temp_dir().join(format!("anagama-d0-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src) in D0_CASES {
        // D0 uses native async frames: keep `await` nodes instead of the
        // promise-chain desugar.
        let outcome = anagama_syntax::parse_source_with_path_keep_await(
            src,
            std::path::Path::new(&format!("{name}.mjs")),
        );
        let hard: Vec<_> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{name}: parse {hard:?}");
        let m = anagama_lower_dyn::lower_dyn(&outcome.module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let mut vm = anagama_lower_dyn::DynVm::new(&m);
        vm.call("main", &[])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let d0_out = vm.output.join("\n");
        let f = dir.join(format!("{name}.mjs"));
        std::fs::write(&f, src).unwrap();
        let run = Command::new(&node_bin).arg(&f).output().unwrap();
        assert!(
            run.status.success(),
            "{name}: node {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
        assert_eq!(d0_out, node_out, "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_typed_signature_edges_vs_node() {
    let node = node_bin();
    let Some(node_bin) = node else {
        eprintln!("node unavailable: D0 typed signature comparison skipped");
        return;
    };
    let dir = std::env::temp_dir().join(format!("anagama-d0sig-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src) in D0_TYPED_SIG_CASES {
        let outcome = anagama_syntax::parse_source_with_path_keep_await(
            src,
            std::path::Path::new(&format!("{name}.mjs")),
        );
        let hard: Vec<_> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{name}: parse {hard:?}");
        let m = anagama_lower_dyn::lower_dyn(&outcome.module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let mut vm = anagama_lower_dyn::DynVm::new(&m);
        vm.call("main", &[])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let d0_out = vm.output.join("\n");
        let f = dir.join(format!("{name}.mjs"));
        std::fs::write(&f, erase_ts_annotations(src)).unwrap();
        let run = Command::new(&node_bin).arg(&f).output().unwrap();
        assert!(
            run.status.success(),
            "{name}: node {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let node_out = String::from_utf8_lossy(&run.stdout).trim().to_string();
        assert_eq!(d0_out, node_out, "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_host_sim_determinism() {
    let src = "const a = random();\nconst b = random();\nconst t1 = nowMs();\nconst t2 = nowMs();\nconst txt = readTextFile(\"/data/msg.txt\");\nconsole.log(t2 - t1);\nconsole.log(txt);\nconsole.log(a === b);\n";
    let run = |seed: u64| -> Vec<String> {
        let outcome = anagama_syntax::parse_source(src);
        let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
        let host = anagama_host::SimHost::new(seed).with_file("/data/msg.txt", "hello-sim");
        let mut vm = anagama_lower_dyn::DynVm::new(&m).with_host(Box::new(host));
        vm.call("main", &[]).unwrap();
        vm.output.clone()
    };
    let r1 = run(7);
    let r2 = run(7);
    assert_eq!(r1, r2, "same seed must replay byte-identically");
    assert_eq!(
        r1[0], "1",
        "virtual clock steps by 1ms per nowMs call: {r1:?}"
    );
    assert_eq!(r1[1], "hello-sim");
    assert_eq!(r1[2], "false", "distinct random draws");

    // Capability denial surfaces as a D0 error, not a silent empty read.
    let outcome =
        anagama_syntax::parse_source("const t = readTextFile(\"/etc/passwd\");\nconsole.log(t);\n");
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let host = anagama_host::SimHost::new(1)
        .with_file("/etc/passwd", "x")
        .deny_all();
    let mut vm = anagama_lower_dyn::DynVm::new(&m).with_host(Box::new(host));
    let err = vm.call("main", &[]).unwrap_err();
    assert!(err.contains("capability denied"), "{err}");
    let _ = anagama_host::SimHost::new(0); // keep trait in scope for Host methods above
}

/// Batch NO: seg0 trampoline — a 300-deep first-await
/// delegation chain completes under the default depth limit
/// (128) instead of Err-ing with call-depth-exceeded.
/// Recorded divergence: past the 32-executor budget the
/// remaining seg0 side effects run after the sync caller
/// (Node interleaves them synchronously); completion and
/// final settlement order are preserved.
#[test]
fn d0_async_delegation_depth_trampoline() {
    let src = "async function down(n) { if (n > 0) { await down(n - 1); } return n; }\ndown(300).then((v) => console.log(\"done\" + v));\nconsole.log(\"sync\");\n";
    // Native async frames (D0): the synchronous delegation prefix is
    // trampolined near the depth bound.
    let outcome = anagama_syntax::parse_source_keep_await(src);
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let mut vm = anagama_lower_dyn::DynVm::new(&m);
    vm.call("main", &[]).unwrap();
    assert_eq!(vm.output, vec!["sync".to_string(), "done300".to_string()]);
}

/// Async `yield*` delegates to the inner async generator and yields its
/// values in order.
#[test]
fn d0_async_gen_yield_star_delegates() {
    let src = "async function* inner() { yield 1; }\nasync function* outer() { yield* inner(); yield 2; }\nasync function main2() { for await (const v of outer()) console.log(v); }\nmain2();\n";
    let outcome = anagama_syntax::parse_source_keep_await(src);
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let mut vm = anagama_lower_dyn::DynVm::new(&m);
    vm.call("__anagama_toplevel__", &[]).unwrap();
    assert_eq!(vm.output, vec!["1".to_string(), "2".to_string()]);
}

/// D0 Error.stack source positions (`file:line:column`) for named calls
/// and `new Error` sites, compared against Node on a CommonJS script.
/// Recorded limit: user frames only (Node's internal loader frames are
/// not modeled); anonymous/arrow frames use declaration/fallback labels.
#[test]
fn d0_error_stack_source_positions_vs_node() {
    let Some(node_bin) = node_bin() else {
        eprintln!("node unavailable: D0 stack source-position comparison skipped");
        return;
    };
    let src = "function inner() { return new Error(\"deep\"); }\nfunction outer() { return inner(); }\nconst e = outer();\nconsole.log(e.stack);\nfunction rec(n) { if (n === 0) { return new Error(\"deep\"); } return rec(n - 1); }\nconst r = rec(2);\nconsole.log(r.stack);\n";
    let dir = std::env::temp_dir().join(format!("anagama-d0-stack-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("stack.js");
    std::fs::write(&f, src).unwrap();
    let real = std::fs::canonicalize(&f).unwrap();
    let outcome = anagama_syntax::parse_source_with_path_keep_await(src, &real);
    let hard: Vec<_> = outcome
        .errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .collect();
    assert!(hard.is_empty(), "parse {hard:?}");
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let mut vm = anagama_lower_dyn::DynVm::new(&m);
    vm.call("__anagama_toplevel__", &[]).unwrap();
    let d0_out = vm.output.join("\n");

    let run = Command::new(&node_bin).arg(&real).output().unwrap();
    assert!(
        run.status.success(),
        "node {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let node_raw = String::from_utf8_lossy(&run.stdout).trim_end().to_string();
    // Node interleaves its internal loader frames; D0 models user
    // frames only, so drop Node's `node:internal/` lines before the
    // exact comparison.
    let node_out = node_raw
        .lines()
        .filter(|l| !l.contains("node:internal/"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(d0_out, node_out, "node:\n{node_raw}");
    let p = real.display();
    assert_eq!(
        d0_out,
        format!(
            "Error: deep\n    at inner ({p}:1:27)\n    at outer ({p}:2:27)\n    at Object.<anonymous> ({p}:3:11)\nError: deep\n    at rec ({p}:5:41)\n    at rec ({p}:5:69)\n    at rec ({p}:5:69)\n    at Object.<anonymous> ({p}:6:11)"
        )
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Q14: deterministic structure-aware fuzz smoke for the parser, D0 and D1
/// pipelines. Bounded source programs (no loops/recursion) are lowered and
/// executed; malformed mutations only exercise the compile paths. Any panic
/// fails the test with the seed.
#[test]
fn q14_parser_d0_d1_fuzz_smoke() {
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0
        }
        fn below(&mut self, n: u32) -> u32 {
            (self.next() >> 33) as u32 % n
        }
        fn coin(&mut self) -> bool {
            self.next() & 1 == 1
        }
    }
    const ATOMS: &[&str] = &[
        "0",
        "1",
        "-2",
        "1.5",
        "NaN",
        "Infinity",
        "\"a\"",
        "\"\\uD83D\\uDCA5\"",
        "true",
        "false",
        "null",
        "undefined",
    ];
    const OPS: &[&str] = &["+", "-", "*", "/", "%", "===", "<", "&&", "||", "|"];
    const CALLS: &[&str] = &[
        "String",
        "Number",
        "Math.abs",
        "Math.floor",
        "JSON.stringify",
    ];
    fn expr(rng: &mut Lcg, depth: u32, vars: &[String]) -> String {
        if depth == 0 {
            if !vars.is_empty() && rng.coin() {
                return vars[rng.below(vars.len() as u32) as usize].clone();
            }
            return ATOMS[rng.below(ATOMS.len() as u32) as usize].to_string();
        }
        match rng.below(5) {
            0 => {
                let a = expr(rng, depth - 1, vars);
                let b = expr(rng, depth - 1, vars);
                format!(
                    "(({a}) {} ({b}))",
                    OPS[rng.below(OPS.len() as u32) as usize]
                )
            }
            1 => {
                let a = expr(rng, depth - 1, vars);
                format!("({} {a})", if rng.coin() { "!" } else { "-" })
            }
            2 => {
                let a = expr(rng, depth - 1, vars);
                format!("({a}, [1, 2])[{ara}]", ara = rng.below(2))
            }
            3 => {
                let a = expr(rng, depth - 1, vars);
                format!("{}({a})", CALLS[rng.below(CALLS.len() as u32) as usize])
            }
            _ => {
                let a = expr(rng, depth - 1, vars);
                let b = expr(rng, depth - 1, vars);
                format!("({a} ? {b} : 0)")
            }
        }
    }

    let mut rng = Lcg(0x51F0_0D15_1234_ABCD);
    for case in 0..48u32 {
        let mut src = String::new();
        let mut vars = Vec::new();
        for i in 0..1 + rng.below(2) {
            let depth = 1 + rng.below(3);
            let e = expr(&mut rng, depth, &vars);
            src.push_str(&format!("const v{i} = {e};\n"));
            vars.push(format!("v{i}"));
        }
        src.push_str(&format!("console.log({});\n", vars.last().unwrap()));
        let outcome = anagama_syntax::parse_source(&src);
        let hard: Vec<_> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "case {case}: parse {hard:?}\n{src}");
        let d0 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Ok(m) = anagama_lower_dyn::lower_dyn(&outcome.module) {
                let mut vm = anagama_lower_dyn::DynVm::new(&m);
                let _ = vm.call("main", &[]);
            }
        }));
        assert!(d0.is_ok(), "case {case}: D0 panicked\n{src}");
        let d1 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Ok(m) = anagama_lower_dyn::lower_dyn(&outcome.module)
                && let Ok(lir) = anagama_lower_dyn::d1::lower_dyn_to_lir(&m)
            {
                anagama_lir::validate(&lir)
                    .unwrap_or_else(|e| panic!("case {case}: D1 invalid LIR {e:?}"));
                let mut vm = anagama_lir::RefVm::new(&lir);
                let _ = vm.call("main", &[]);
            }
        }));
        assert!(d1.is_ok(), "case {case}: D1 panicked\n{src}");
    }

    // Byte-level mutations of valid sources exercise error paths only.
    const SEEDS: &[&str] = &[
        "const x = 1 + 2; console.log(x);\n",
        "class A { m(){ return 1; } } new A().m();\n",
        "try { throw 1; } catch (e) { e + 1; } finally { }\n",
        "const r = /a[\\u{1F600}]/u; r.test(\"a\");\n",
    ];
    const CHARS: &[char] = &[
        '{', '}', '(', ')', '[', ']', ';', ',', '.', '"', '\'', '`', '\\', '/', '*', '+', '-', '=',
        '<', '>', '!', '?', '$', ' ', '\n', '\0', '\u{1}', '\u{feff}', 'é', '💥', '0', 'a',
    ];
    for case in 0..200u32 {
        let src0 = SEEDS[(case as usize) % SEEDS.len()];
        let mut chars: Vec<char> = src0.chars().collect();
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
        let src: String = chars.into_iter().collect();
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let a = anagama_syntax::parse_source(&src);
            let _ = anagama_syntax::parse_source_keep_await(&src);
            if let Ok(m) = anagama_lower_dyn::lower_dyn(&a.module)
                && let Ok(lir) = anagama_lower_dyn::d1::lower_dyn_to_lir(&m)
            {
                let _ = anagama_lir::validate(&lir);
            }
        }));
        assert!(run.is_ok(), "case {case}: parser/D0/D1 panicked on {src:?}");
    }
}

/// Q14: deeply nested JSON must return an Err from the shared parser rather
/// than overflowing the stack, and D0 must surface it as a catchable throw.
#[test]
fn q14_d0_deep_json_parse_is_bounded() {
    let payload = format!("{}{}", "[".repeat(6000), "]".repeat(6000));
    let src = format!(
        "try {{ JSON.parse(\"{payload}\"); console.log(\"ok\"); }} catch (e) {{ console.log(\"threw\"); }}\n"
    );
    let outcome = anagama_syntax::parse_source(&src);
    let hard: Vec<_> = outcome
        .errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .collect();
    assert!(hard.is_empty(), "parse {hard:?}");
    let m = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let mut vm = anagama_lower_dyn::DynVm::new(&m);
    vm.call("main", &[])
        .expect("deep JSON must throw, not abort");
    assert_eq!(vm.output, vec!["threw".to_string()]);
}

/// Q14 extension: deterministic structured fuzz smoke for regex,
/// JSON hooks, microtask ordering and module interop through the D0/D1
/// pipelines. Each case is bounded and any panic or invalid LIR fails
/// with the case number.
#[test]
fn q14_security_fuzz_regex_json_async_modules() {
    struct Rng(u64);
    impl Rng {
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
    const REGEX_PATTERNS: &[&str] = &[
        "(a+)+$",
        "(a|aa)+$",
        "(?<x>a+)\\k<x>",
        "(?<=a)b",
        "[\\u{1F600}-\\u{1F64F}]+",
        "(?:ab|a)*?c",
        "(?i:a)(?=B)",
        "\\p{Letter}+",
        "",
        "(",
    ];
    const SUBJECTS: &[&str] = &["", "a", "aaaab", "a😀b", "abc123", "A\nB"];
    let mut rng = Rng::new(0x51F0_5EC0_2026);
    for case in 0..96u32 {
        let (src, files) = match case % 4 {
            0 => {
                let pat = REGEX_PATTERNS[rng.below(REGEX_PATTERNS.len() as u32) as usize];
                let subj = SUBJECTS[rng.below(SUBJECTS.len() as u32) as usize];
                let pat_lit = serde_json::to_string(pat).unwrap();
                let subj_lit = serde_json::to_string(subj).unwrap();
                let flags = ["", "g", "u", "gu", "i", "y"][rng.below(6) as usize];
                (
                    format!(
                        "try {{ const r = new RegExp({pat_lit}, {flags:?}); console.log(r.test({subj_lit}), r.exec({subj_lit})); }} catch (e) {{ console.log(e.name); }}\n\
                         try {{ console.log({subj_lit}.replace(new RegExp({pat_lit}, {flags:?}), \"$1x\")); }} catch (e) {{ console.log(e.name); }}\n"
                    ),
                    vec![],
                )
            }
            1 => {
                let keys = ["\"a\"", "\"b\"", "\"a\", \"b\", \"a\"", "[]"];
                let space =
                    ["undefined", "0", "2", "12", "\"abcdefghijkl\""][rng.below(5) as usize];
                let src = format!(
                    "const root = {{a: {case}, b: [1, 2, {{c: 3}}]}};\n\
                     function replacer(k, v) {{ return {}; }}\n\
                     function reviver(k, v) {{ return {}; }}\n\
                     try {{ console.log(JSON.stringify(root, {}, {space})); }} catch (e) {{ console.log(e.name); }}\n\
                     try {{ const p = JSON.parse(\"{{\\\"a\\\":1,\\\"b\\\":[true,null]}}\", reviver); console.log(JSON.stringify(p)); }} catch (e) {{ console.log(e.name); }}\n",
                    if rng.coin() {
                        "v"
                    } else {
                        "typeof v === \"number\" ? v * 2 : v"
                    },
                    if rng.coin() {
                        "v"
                    } else {
                        "typeof v === \"number\" ? v + 1 : v"
                    },
                    keys[rng.below(keys.len() as u32) as usize],
                );
                (src, vec![])
            }
            2 => {
                let n = 1 + rng.below(3);
                let src = format!(
                    "console.log(\"sync\");\nqueueMicrotask(() => console.log(\"q\"));\n\
                     Promise.resolve({n}).then(v => console.log(\"p\", v));\n\
                     Promise.all([1, Promise.resolve(2)]).then(v => console.log(v.join(\",\")));\n\
                     Promise.allSettled([Promise.resolve(1), Promise.reject(\"e\")]).then(v => console.log(v.length));\n\
                     Promise.any([Promise.reject(1), Promise.resolve(2)]).then(v => console.log(v));\n\
                     new Promise((res, rej) => {{ if ({n} % 2 === 0) res({n}); else rej(\"r\"); }}).then(v => console.log(\"t\", v)).catch(e => console.log(\"c\", e));\n\
                     async function f() {{ try {{ await 0; if ({n} > 1) throw new Error(\"x\"); return 1; }} catch (e) {{ return 2; }} finally {{ console.log(\"finally\"); }} }}\n\
                     f().then(v => console.log(\"f\", v));\n"
                );
                (src, vec![])
            }
            _ => {
                let n = 2 + rng.below(2);
                let mut files = Vec::new();
                for i in 0..n {
                    let next = (i + 1) % n;
                    let ext = if i % 2 == 0 { "mjs" } else { "cjs" };
                    let next_ext = if next.is_multiple_of(2) { "mjs" } else { "cjs" };
                    let content = if ext == "mjs" {
                        format!(
                            "import {{ v{next} }} from \"./m{next}.{next_ext}\";\nexport const v{i} = {i} + (typeof v{next} === \"number\" ? v{next} : 0);\nexport default v{i};\n"
                        )
                    } else {
                        format!(
                            "const d = require(\"./m{next}.{next_ext}\");\nmodule.exports = {{ v: {i}, d: d && d.v }};\n"
                        )
                    };
                    files.push((format!("/modtest/m{i}.{ext}"), content));
                }
                let entry = if rng.coin() {
                    "try { const m = require(\"./m0.mjs\"); console.log(m.v, m.d); } catch (e) { console.log(\"E\", e.name); }\n".to_string()
                } else {
                    "import(\"./m0.mjs\").then(m => console.log(m.v, m.default)).catch(e => console.log(\"E\", e.name));\n".to_string()
                };
                (entry, files)
            }
        };
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let outcome = anagama_syntax::parse_source(&src);
            let hard: Vec<_> = outcome
                .errors
                .iter()
                .filter(|e| !e.contains("ADR-30"))
                .collect();
            assert!(hard.is_empty(), "case {case}: parse {hard:?}\n{src}");
            if let Ok(m) = anagama_lower_dyn::lower_dyn(&outcome.module) {
                let mk_host = || {
                    let mut h = anagama_host::SimHost::new(0);
                    for (p, c) in &files {
                        h = h.with_file(p, c);
                    }
                    h
                };
                let mut vm = anagama_lower_dyn::DynVm::new(&m)
                    .with_host(Box::new(mk_host()))
                    .with_base_dir(std::path::PathBuf::from("/modtest"));
                let _ = vm.call("main", &[]);
                if let Ok(lir) = anagama_lower_dyn::d1::lower_dyn_to_lir(&m) {
                    anagama_lir::validate(&lir)
                        .unwrap_or_else(|e| panic!("case {case}: D1 invalid LIR {e:?}\n{src}"));
                    let mut rvm = anagama_lir::RefVm::new(&lir)
                        .with_host(Box::new(mk_host()))
                        .with_step_limit(4000);
                    let _ = rvm.call("main", &[]);
                }
            }
        }));
        assert!(run.is_ok(), "case {case}: D0/D1 panicked\n{src}");
    }
}
