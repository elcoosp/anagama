# D1 closures revisited (2026-12-13, Batch GD)

Re-scoped design note superseding the Batch BA NO-GO ("D1 closure
calls recorded NO-GO: needs Fn kind + capture-arg plumbing +
per-backend indirect calls"). This note costs the work against
the *current* D1 state (after Batches EE–FS: Obj kind, two-pass
param/return inference, globals, checked gets, cross-frame
throws) and records a decision. No code changes.

## Current D1 surface (probed 2026-12-13)

| Program shape | D1 outcome | D0 outcome |
|---|---|---|
| `make(41)` returning `n`-capturing closure, called | `D1 v0 unsupported bytecode in make: LoadCell(0)` | runs (41) |
| Mutable counter closure (`c = c + 1` captured) | `LoadCell(0)` Err | runs (1, 2) |
| Higher-order `apply(f, x)` indirect call | `unsupported bytecode in apply: CallValue` | runs (42) |
| Zero-capture arrow `const add = (a,b) => a+b` | `unsupported bytecode in main: MakeClosure { func: 1, ncaptures: 0 }` | runs (42) |

So *every* closure form Errs in D1 today, including the trivial
zero-capture case. The Errs are explicit (lowering-time), never
silent miscompiles — that property must be preserved by any
implementation: unsupported sub-shapes keep Erring by name.

## What D0 already has (the model to reuse)

- `DynFn` templates carry captures appended after params:
  `locals2[params.len() + k]` at every call site (CallValue,
  CallValueThis, NewCallValue, invoke_obj_method).
- `cell_locals` flags mark live-binding locals; `LoadCell` /
  `ReboxLocal` / `ReboxLocalKeep` / `BindCapture` implement
  per-iteration cells and self/mutual recursion.
- MakeClosure pops `ncaptures` values into `ClosureVal.captures`.

## What D1 would need

1. **A `Kind::Fn { func: u32, ncaptures: usize }`** (or a
   capture-env kind). Values flow through kind-tracked locals,
   phis, and call args, so the kind must carry enough to type
   capture slots: per-capture kinds inferred like params
   (unanimous across creation sites; mixed/missing Err). A
   zero-capture closure is the degenerate case (`ncaptures: 0`).
2. **Capture-arg plumbing in strict relowering**: template
   `param_tys` gain capture params after declared params
   (mirroring D0 layout). Capture *values* at MakeClosure sites
   are typed-checked against inferred capture kinds; mismatches
   Err (same discipline as param inference, Batch EK).
3. **Environment representation for captures**:
   - *By-value snapshot (simplest)*: env is a heap object
     (existing D1 Obj machinery: synthetic shape with fields
     `c0..cn`, field kinds from inference) allocated at
     MakeClosure via the existing ObjectNew path, passed as an
     extra `Ptr` param. Immutable captures only: creation sites
     whose capture locals are never reassigned (`cell_locals ==
     false` in D0 terms) can use snapshots; mutable captures
     keep Erring.
   - *Live cells*: each mutable capture is a one-field Obj
     (cell) allocated per binding; `LoadCell`/`StoreCell`
     become LOAD_SLOT/STORE_SLOT on the env. Per-iteration
     `ReboxLocal` becomes "allocate a fresh env-cell set for the
     iteration" — the loop-body lowering already materializes
     locals snapshots for phis, so the incremental cost is
     moderate but interacts with phi materialization.
4. **Indirect calls**: `CallValue` needs a dynamic dispatch
   mechanism per backend:
   - Clif: a per-module function table (index -> compiled fn
     address) registered like the JSON shape registry; CALL
     loads the entry and calls indirectly. Capture env (if
     any) passed as hidden first arg after `this`.
   - Stencils (aarch64/x86): witness-table dispatch already
     exists for sealed CALL_INDIRECT (Q2.3); D1 would reuse
     the same table shape with capture-arg slots.
   - Wasm: `call_indirect` through the existing table
     population (witness tables already populated via
     `table.set`); signature must include capture params.
   - RefVm: direct template-index dispatch (trivial).
5. **Return-kind inference for closure bodies** already exists
   (Batch EW fixed point); closure templates participate as
   ordinary functions once their capture params are seeded.

## Phased slice (if revisited)

- **Phase 1 — zero-capture closures + indirect calls.**
  `Kind::Fn` with `ncaptures: 0`; MakeClosureMemo/MakeClosure
  with zero captures materialize as func-index values; CallValue
  dispatches through backend tables. Unlocks arrow utilities
  (`xs.map(x => x + 1)` callback *creation* still needs
  CallValue at the map site — with the table it runs).
  Estimated: 1 kind + 4 backend dispatch paths + tests ≈
  comparable to the FI globals batch (which touched all 5
  surfaces for two ops). Everywhere else keeps explicit Errs.
- **Phase 2 — by-value captures (immutable).** Synthetic env
  shapes + capture-kind inference. Unlocks factory closures
  over params/constants. +1 batch.
- **Phase 3 — live cells.** Mutable captures + per-iteration
  reboxing. Hardest interaction (phi materialization, EO
  union-local rules inside captured cells). +1–2 batches.

## Risks / invariants that must hold

- Kind inference holes must Err, never default to Num (the
  FK/FQ probe-placeholder discipline): recursive closure groups
  (self/mutual captures via BindCapture) have no unanimous
  creation-site kinds in general — keep them Err-phase-3.
- Capture env objects must be GC/host-lifetime consistent with
  the current no-GC heap model (documented leak, same as Obj).
- Sealed tier is unaffected (closures already Err there via
  `new expressions unsupported` / unknown-function paths);
  T0 oracle runs closures via anagama-interp — D1 must match D0,
  not T0, on these shapes (D0_CASES style pins).

## Decision

**NO-GO for now (recorded 2026-12-13), revisit when either:**
(a) a typed-program corpus target demonstrably needs closures
in D1 (today's 12/12 corpus libs all run in D0; D1's wins are
numeric/Obj-shaped typed code where closures are rare), or
(b) the per-backend indirect-call tables land for another
reason (e.g. sealed CALL_INDIRECT broadening), making Phase 1
marginal cost small.

Until then D0 remains the closure tier and D1 keeps its four
explicit Err surfaces above. This note is the costed plan if
the trigger fires.
