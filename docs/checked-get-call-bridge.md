# Checked-get → call bridges in D1 — design evaluation (Batch X)

Status: **design only, not implemented.** ArrIdx results remain
print/condition-only in D1 (Batches T–W). This note evaluates passing
a checked-get result as a call argument.

## Why this needs a design pass

D1 call arguments go through the LIR arg pool as SSA values with
static kinds. An ArrIdx result is not an SSA value: it is a
(flag_slot, elem_slot, elem_kind) triple in the locals array,
materialized by the B3 block split. Passing it to a callee requires
producing a real SSA value at the call site:

- In-range, Num elem: the element f64 (already in elem_slot).
- In-range, Bool elem: f64 1.0/0.0 (already the stored form).
- Out-of-range: JS passes `undefined`; D1 callee params are all f64,
  and JS `ToNumber(undefined)` is `NaN` — so the bridge value is
  `f64::NAN`, which matches JS numeric-param coercion exactly.
- Str elem: JS would pass the string; D1 params are f64-only, so a
  string checked-get as an argument must stay an Err (consistent with
  Str call args being Err today).

## Sketch (when implemented)

In the D1 `Call` arm, for each ArrIdx argument (ArrNum/ArrBool only):

1. Emit a flag test + CondBranch (the same shape as the ArrIdx print
   split): in-range block loads elem_slot into a fresh result local
   (a reserved temp slot); OOB block stores a NaN const
   (`CONST_NUM` with `f64::NAN` bits — the const pool carries f64
   bit patterns, so NaN is representable).
2. Join block loads the temp as the argument SSA value (LOAD_ARR
   F64), kind Num.
3. Multiple ArrIdx args split sequentially; each join's fallthrough
   must thread the resume tracking exactly like the print split
   (Batch T machinery) — the call itself emits in the final join
   block.

Cost: no new LIR ops; backends already execute every piece
(LOAD_ARR/STORE_ARR/CMP_I/CondBranch/CONST_NUM) — verified by the B3
print/condition slices. The risk is purely lowering complexity
(block-split bookkeeping around calls, loops containing calls with
checked args), not backend support. x86_64 stencil parity by
cross-check, as with prior slices.

## Interaction with existing restrictions

- `a[i]()` (calling the element): still Err — ArrIdx is not callable
  and the bridge produces only f64.
- Method calls (`a[i].toUpperCase()`): still Err (StrCall receiver
  must be Str/IdxStr kind, ArrIdx is neither).
- Passing ArrIdx to host intrinsics (`Math.abs(a[i])`): same bridge
  applies if implemented in the shared call-arg path; decide then.

## Recommendation

Implement when a consumer needs `f(a[i])` in D1 code. The slice is
lowering-only (no backend work), with per-backend tests mirroring
`d1_checked_get_condition`. Until then ArrIdx-as-argument stays an
explicit Err via the existing `no_str` guard at call sites.
