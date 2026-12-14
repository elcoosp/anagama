# D0 JSON.parse schema plumbing for D1 — design note (not implemented)

Status: design note only (Batch FA). D1 JSON.parse is a recorded
NO-GO (see EZ); this note records what the first step would be if
the feature is ever prioritized.

## Goal

Let D1 lower `JSON.parse(s) as T` into LIR `JSON_PARSE` with a
static shape index, so the existing host tables (names/types)
decode fields with kinds. D0 keeps its dynamic behavior.

## Sketch

1. Converter (`anagama-syntax`): keep the cast target. Today
   `Expr::TypeCast(inner, _) => self.expr(inner)` in
   anagama-lower-dyn drops it. The D1-relevant path would be a new
   bytecode variant `JsonParseShape { shape: u32 }` emitted only
   when the cast target is an object type literal with all-known
   field types.
2. Shape interning at lowering: D1 currently interns shapes only
   from ObjectNew sites (DynModule.shapes grows there). Annotated
   types would need `TyExpr -> (field names, kinds)` resolution and
   interning in the same table (dedup by names).
3. D0 ignores the shape (dynamic parse unchanged); D1 reads it:
   `JSON_PARSE(shape_idx)` already exists in LIR and the host
   tables are already built from LirModule shapes in D1.
4. Field-kind tracking: parsed fields become the shape's recorded
   kinds; missing fields in JSON must default per kind (host does
   zero/null). Ptr fields need valid string pointers from the host
   (it allocates them already).

## Cost/risk

- anagama-syntax cast preservation + a ByteInst variant (touches all
  walkers, jsemit, D0 exec ignore arm).
- Shape interning for type annotations (new in the D0 lowering
  path; sealed already does it in its own ShapeBuilder).
- D1: JsonParse arm mapping bytecode shape -> LIR JSON_PARSE +
  push Kind::Obj; then field access works via the existing Obj slice.
- Test surface: JSON field kinds (num/str/bool/obj), missing
  fields, malformed input Err classes.

Estimated 200-350 lines. Until then D1 Errs explicitly and D0/sealed
cover the feature.
