# Bounds-checked array get for D1 — design evaluation (Batch S)

Status: **B3 implemented (Batch T)** as a print-only checked get in D1;
full tagged-undefined evaluation (B1) remains future ADR-level work.
This note records the evaluation history.

## Problem

JS `a[i]` out of range yields `undefined` (no throw). D1's current LIR
array ops have no bounds discipline:

- RefVm `LOAD_ARR` returns 0 for out-of-range reads.
- Cranelift `LOAD_ARR` loads raw memory past the host allocation.
- Stencil/wasm loads read linear/exec memory unchecked.

So a naive D1 `ArrayGet` lowering would silently produce wrong values
(or UB) instead of `undefined`. D1 therefore rejects user-array
indexing outright (Batch Q), while `ArrayLen` (header read) is sound.

## Why not LIR GUARD (op 44)?

Evaluated in Batch R. `GUARD` is a *fatal type guard*, not a value
producer:

- Cranelift: `anagama_guard_check` calls `std::process::exit(3)` on failure
  for Ptr kinds (1/3); identity otherwise — cannot yield `undefined`.
- RefVm: returns `Err` on kind mismatch.
- Stencil (aarch64): no GUARD arm at all (unsupported-op error).
- Wasm: passthrough.

It cannot express "yield undefined on OOB" on any backend. Rejected.

## Options

### B1. Tagged undefined representation (full fix, ADR-level)

Adopt the ADR-50 boxed/tagged 64-bit value representation in D1
(NaN-boxed `undefined` tag), with a checked-get op
`ARR_GET_CHECKED(arr, idx) -> tagged value`. This is the principled
end state (full JS value semantics), but it is a representation
migration: every D1 kind rule, the locals-array encoding, and the
Cranelift/stencil/wasm value types (currently raw F64/Ptr slots) would
change. Cost: an ADR-50 amendment plus a multi-backend migration.
Not a slice.

### B2. Checked-get returning 0 on OOB (rejected)

Matches RefVm's current accidental behavior. JS coerces `undefined`
to `NaN` in arithmetic and `false` in comparisons; `0` coerces to
itself, producing silent wrong answers. Rejected on principle
(explicit Err beats wrong value).

### B3. Print-only checked get (cheapest sound slice) — IMPLEMENTED Batch T

Restrict checked indexing to values consumed only by `console.log`:
D1 lowers `a[i]` (kind `ArrIdx`) via an explicit bounds compare
(`ARR_LEN` + `CMP_I`) branching to either `LOAD_ARR` (in range) or a
new `PRINT_UNDEFINED` path (out of range). Kind discipline: the
result may only flow to Print (any other use — binop, store into a
typed local, return — is an Err), mirroring the `IdxStr` approach for
string indexing. Costs:

- D1 lowering: block splitting mid-expression (current block ends at
  the checked get; two successor blocks; result communicated via a
  fresh locals-array slot). D1's leader reconstruction survives this
  because the split is internal to one D0 instruction.
- One new tiny op or host fn for printing `undefined`
  (RefVm line push; Clif/stencil host; wasm import) — patterned after
  `PRINT_BOOL`.
- Backend tests on RefVm/Clif/stencil/wasm, x86_64 by cross-check.

Limitations: `a[i]` in arithmetic still Errs; `a[i] === undefined`
Errs; nested `a[i][j]` Errs (result kind is print-only). Those need
B1. B3 is sound but narrow — worth building only when a real consumer
needs print-only dynamic indexing.

## Recommendation

B3 landed in Batch T: `console.log(a[i])` is bounds-checked with JS
`undefined` display on RefVm/Cranelift/stencil/wasm (x86_64 stencil by
cross-check parity); all other uses of the result remain explicit
Errs. Treat B1 (tagged undefined) as part of the ADR-50 boxed-ABI
migration rather than a standalone slice; lifting the remaining Errs
requires B1, not more B3.
