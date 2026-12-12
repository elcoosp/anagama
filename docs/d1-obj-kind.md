# D1 Obj kind — design sketch (not implemented)

Status: design note only (Batch DL row 317). No code change is
proposed or scheduled by this note; it records what a minimal
object slice in D1 would require so the DJ NO-GO (JSON.parse in
D1) can be revisited against concrete costs.

## Current state

- D1 `Kind` has no object variant. Object creation, field
  access, and method calls from D0 bytecode are explicit Errs.
- D0 (`DynVm`) executes all of the above dynamically.
- Sealed tier has full object support via TIR shapes, but that
  path is typed and whole-program; D1 is untyped bytecode
  lowering with per-value kind tracking.

## Minimal slice (hypothetical)

1. `Kind::Obj { shape: ShapeId }` produced by the D0
   object-allocation bytecode, where `ShapeId` indexes a shape
   table D1 builds from `DynModule` shapes (field names +
   declared field kinds when statically known).
2. `FieldGet` lowers to `LOAD_SLOT` with the shape's static
   slot index; result kind = the slot's declared kind, or an
   explicit Err when the field kind is not statically known
   (mixed-type fields stay D0-only, mirroring the AZ param
   NO-GO rationale).
3. `StoreSlot`/field stores only into slots whose kind matches
   the stored value's kind (kind-tracked writes).
4. Schema'd JSON: a `JsonParse`-like bytecode carrying a shape
   id (the sealed `JSON.parse(...) as T` pattern) lowers to LIR
   `JSON_PARSE` with that shape index. Unschema'd dynamic
   `JSON.parse` (current D0 form) remains an explicit D1 Err —
   keys are not statically enumerable, so no registry entry can
   be built at compile time.

## Costs and risks

- Every new kind interacts with phi widening, locals
  snapshot/reconstruction, checked-get bridges, and typeof
  folds — historically the most bug-prone D1 surface (see
  Batches T–DD). An Obj kind touches all of them.
- Shape identity must be stable across functions in a module:
  D0 shapes are registered dynamically per allocation site;
  lifting them to a static table needs a module-level
  canonicalization pass D1 does not currently have.
- Field-kind heterogeneity (same field assigned different
  kinds at different sites) has no sound static answer in a
  kind-tracked-per-value system; the honest behavior is an
  explicit Err, which limits the slice to monomorphic shapes.

## Revisit triggers

- A concrete program class that is D0-only solely for want of
  monomorphic field access (not dynamic keys, not prototypes).
- The sealed tier proving insufficient for that class.

Until then: objects stay D0 (dynamic) and sealed (typed);
D1 Errs explicitly. This matches the DJ record.
