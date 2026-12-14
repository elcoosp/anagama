# Sealed union runtime tagging — design sketch (Batch CW, not implemented)

## Status update (Batch EJ, 2026-12-12)

Still not implemented. Since the sketch below: TIR gained
Ty::Null + Op::ConstNull (CR); homogeneous scalar unions dedup
and fold in typeof/eq (DA); merged object unions compare via
PtrEq (CW) and fold typeof (CU/CY); Object.is works on concrete
kinds (CW). Mixed scalar unions (number|string etc.) still Err
explicitly for typeof/eq (CV/CZ pins), and a T0-only runtime
tag was rejected as tier-divergent (Batch DC). The pair-widening
sketch below remains the sanctioned path when prioritized.

## Where the F64 assumption lives (Batch EN audit)

`anagama-repr::abi_of(Ty::Any | Ty::Union(_)) = Abi::Boxed`, and
`anagama-lir::map_ty` maps `Boxed -> LTy::F64`. So every union value
occupies an F64 LIR slot, while its members may be Ptr (Obj/Arr/
Str/Null) or I64 (Bool). Joins that mix a Ptr branch with a
Union-typed slot are verifier-invalid (Clif) or silently
bit-reinterpret (RefVm) — demonstrated by the optional-pattern
ternary probe (Batch EM). A tagged representation must either
widen union slots to a pointer-capable type with a tag word, or
lower unions as explicit tag+payload pairs (sketch below).

## Problem

Sealed-tier unions (`Ty::Union`) currently have no runtime tag:
values are raw f64/ptr SSA. `typeof` on a mixed union and
`=== null` on a union operand therefore cannot be answered
statically and are explicit compile Errs (Batch CS guard, CV pins).
Homogeneous object unions fold (typeof always "object", CU).

## Sketch

Represent union values as a pair (tag: i64, payload: i64/f64 bits)
in LIR: every Union-typed TIR value lowers to a tagged cell or a
two-word struct. Changes needed:

1. TIR: `Ty::Union` values get `Op::Tag(i64 const)` on construction
   (each member branch stamps its tag index) and `Op::Untag` on
   member access (existing FieldGet/ArrayGet paths already know
   the expected member via type-directed lowering).
2. LIR: tag+payload as two SSA values threaded through idmap —
   the conversion layer (`anagama-lir` TIR->LIR) must widen its
   idmap to pairs for Union-typed ids; every consumer of a union
   id must project payload (and tag when discriminating).
3. Backends: no changes (values stay f64/i64/ptr triples in
   registers/locals arrays — D1 locals array already slots both).
4. typeof/eq folds become runtime tag switches: tag -> const
   type-name string; eq vs null compares tag to the null tag id.

## Cost/risk

The idmap widening touches every TIR op conversion arm that can
produce/consume unions (calls, returns, fields, arrays of unions).
Estimated 300-500 lines + backend re-validation. Until then:
homogeneous folds (CU) + explicit Errs (CS) are the honest state.

Cost refresh after the EN audit (2026-12-12): the central change is
`abi_of(Union)`/`map_ty` (currently Boxed -> F64) plus pair threading
for every union id. Evidence since the sketch: ternary null-joins are
verifier-invalid without tags (EM), sealed scalar-union equality and
mixed typeof are explicit Errs (CZ/DA), and merged object unions
already compare via PtrEq (CW/CY). A tag word alongside the Payload in
the locals array is compatible with D1's existing slot pairs, which
lowers the backend risk; the remaining cost is the TIR/LIR idmap
widening and re-pinning the union Err tests to positive cases.
