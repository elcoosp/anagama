# JSON ops in the wasm emitter — ABI design note (Batch W)

Status: **implemented (Batch Y)** exactly as designed below: emitter
data-segment tables + two emit arms; executed under wasmtime via
cg-patch (parse) and driver pipeline (parse + decodeInto) tests.

## Current state (native tiers)

Clif host functions already define the de-facto ABI:

- `anagama_json_parse(src_ptr, names_ptr, types_ptr, n) -> obj_ptr`
- `anagama_json_decode_into(src_ptr, names_ptr, types_ptr, n, obj_ptr) -> obj_ptr`

Memory contracts (shared with the rest of the CG host layer):

- Strings are `[len i64 LE][utf8 bytes]` at an i64 pointer.
- `names_ptr` points to an i64 array of string pointers, one per shape
  field, in shape order.
- `types_ptr` points to an i64 array of per-field codes:
  `0` = f64 number, `1` = string, `2` = bool (see
  `anagama-cg-clif/src/host.rs::anagama_json_parse`).
- Parsing is flat-schema only: nested objects/arrays as field values
  are guard failures on native tiers too (recorded limit).

## Proposed wasm ABI

Identical contracts, i32 pointers (the wasm emitter's established
convention for string/array pointers; LIR i64 pointers are wrapped at
call boundaries exactly as `anagama_print_str`/`anagama_alloc_arr` already do):

- `anagama_json_parse(src: i32, names: i32, types: i32, n: i32) -> i32`
- `anagama_json_decode_into(src: i32, names: i32, types: i32, n: i32, obj: i32) -> i32`

Emitter work (the only production-code change):

1. Prescan: collect shapes referenced by JSON ops (as the emitter
   already collects needed imports and funcref-table regions).
2. Data segments: after the string pool, emit per-shape static tables
   in linear memory:
   - the shape's field-name strings (reusing the existing
     `[len][bytes]` string layout and address allocator), then
   - a `names` array: `n` little-endian i64 slots holding those string
     pointers (values stored as i64 so host code reads one layout on
     every tier), then
   - a `types` array: `n` i64 kind codes derived from the LIR shape's
     field `LTy`s (F64->0, Ptr->1 for string fields, I64->2).
   Tables are read-only constants; addresses are fixed at emit time
   like string-pool addresses today. Obj fields (nested) have no code
   in this ABI and remain a compile-time Err, matching native.
3. Emit arms: wrap pointer operands to i32, push table addresses as
   `i32.const`, push `n` as `i32.const`, call import, extend result.

Host implementations (test-side, wasmtime `func_wrap` in cg-patch /
driver harnesses): mirror the Clif host logic over linear memory —
read the source string, read names/types tables, parse with the
existing `anagama_lir::json` parser (host-side Rust, not wasm code),
allocate the result object in the harness bump allocator with the
standard field-slot layout. A future production wasm host (WASI-style)
would implement the same contract once; no LIR or Clif changes.

## Risks / open questions

- Address allocation: the emitter's string-pool allocator must be
  extended to reserve table space without colliding with the
  data-segment layout or the harness bump region (8192+ today).
  Tables are small (n <= 8 per shape in practice); allocate them
  immediately after the string pool with 8-byte alignment.
- Type-code fidelity: LIR `LTy` for a field is lossy (Ptr conflates
  string/object/array). The emitter must follow the same rule the
  Clif backend uses when it materializes its tables — confirm the
  exact mapping against `anagama-cg-clif`'s JSON table construction
  before implementing, and pin it with a differential test
  (same JSON input, same decoded fields, host vs wasm).
- Streaming decode (`decodeInto` wedge semantics, no-alloc cert):
  the ABI above fits `JSON_DECODE_INTO` unchanged (obj pointer is
  passed through); the no-alloc property is a host-implementation
  property, as on native.

## Recommendation (as implemented)

The slice landed as designed: emitter data segments + two emit arms
(small), wasmtime harness implementations in cg-patch/driver tests
(test-only), verified against the same fixtures the Clif host uses.
No LIR, TIR, or Clif-host changes were needed.
