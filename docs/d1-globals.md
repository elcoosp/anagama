# D1 globals — implementation note

Status: implemented (Batch FI host-backed ops across RefVm/Clif/
stencils/wasm). The notes below describe the implemented slice and
the explicit Errs that remain.

## Implemented

- D0: top-level VarDecl/FnDecl names live in `DynModule.globals`
  (name list); DynVm owns a globals Vec; nested closures read/write
  them live; TDZ sentinel until declaration runs.
- D1: module globals are host-backed via LIR `LOAD_GLOBAL` (106) and
  `STORE_GLOBAL` (107), packed `(module_id << 16 | index)` so lowered
  modules never collide. RefVm, Clif, stencils and wasm each provide
  typed I64/F64/Ptr accessors. The module id is unique per
  `lower_dyn_to_lir` call.
- Kinds are inferred from all store sites across functions (probe
  rounds converge, then a strict pass enforces them). Num/Bool globals
  use F64 slots; Str/Obj/Arr/Regex globals use Ptr slots.
- Pair-backed unions use hidden host slots `N + 2i` (flag) and
  `N + 2i + 1` (element): ArrIdx/PhiBool, ObjNull, NumStr, VoidNum,
  StrBool, RegexStr, NullNum, StrNull, and the generic tagged union
  (shared tags: undefined/null/num/str/bool/obj/regex/fn). Any mix of
  Void, Num and VoidNum stores synthesizes the VoidNum marker (an
  uninitialized global later assigned a number is a Void|Num union),
  Num<->Str stores synthesize NumStr regardless of order, and any
  cross-family combination (e.g. Bool + Obj, Str + Fn, Num+Str+Null)
  uses the generic tagged pair. Cross-function reads refresh the pair
  from the host slots.
- Global stores and loads carry RegExp flag/provenance, exec-shaped
  match provenance and Error constructor identity.

## Remaining explicit Errs

- Kinds that cannot share a tagged pair (arrays, checked-get results,
  errors, phi-bool markers) still Err when mixed into a union. A
  generic union === against a function arm is an explicit Err (fresh
  closure identity is not recoverable from the tagged payload).
- Top-level function declarations that are used as values, and any
  closure capture of a global (`LoadGlobalCapture`), need closure
  cells: D1 keeps them as unsupported-bytecode Errs.
- Void|Num locals (non-global) still Err; only params and globals
  use the pair marker.

## Corpus census (Batch FD probe, 2026-12-13)

The original census found 65/115 D0 cases blocked on globals bytecode
with the host-backed ops now implemented; the remaining D0-corpus D1
losses are dominated by closures/objects/try and other surfaces.
