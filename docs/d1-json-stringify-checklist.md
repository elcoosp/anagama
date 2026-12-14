# Value-returning JSON_STRINGIFY host op — implementation checklist (not implemented)

Status: checklist only (Batch FB). The D1 slice would serialize a
static-shape object (from `JSON.stringify(o)`) into a `Str` value.
Estimated surfaces, by analogy with `PRINT_OBJ` + `JSON_PARSE`:

## LIR

1. New op const (e.g. next free slot after PRINT_PHIBOOL=86 region —
   renumbering after 100 for JSON ops already has JSON_PARSE=100+;
   assign the next free value and add it to the uniqueness test).
2. `validate()`: operand uses (obj ptr) and dst typing.
3. `to_text()` name entry.

## Backends

4. **RefVm**: walk HeapObj::Slots with the module shape fields
   (names + LTy kinds) — slots hold bits; Str fields are string ptrs,
   Num fields f64 bits, Bool i64 bits (format per kind). Missing slot
   (shorter than shape) -> null. Undefined sentinels need a marker
   convention (Void fields serialize by omission).
5. **Cranelift**: HOSTS table entry + host fn `anagama_json_stringify_obj`
   in anagama-cg-clif::host (ptr, shape metadata ptrs like parse).
6. **aarch64 stencil**: size-table entry + emit (load ptr/shape aux,
   call host from pool) + needed-host prescan + host registration.
7. **x86_64 stencil**: same (byte-size accounting + emit).
8. **Wasm emitter**: import signature, prescan, emit call; driver +
   cg-patch harness registrations (bump-allocated result string).

## Host runtime (shared)

9. One serializer used by clif/stencil hosts: field names as string
   ptrs (like the JSON registry), kinds 0=f64/1=str/2=bool;
   escaping rules must match D0's `DynVm::json_stringify` exactly
   (undefined omitted in objects, null encoding, key order = shape
   order, compact separators).

## D1 lowering

10. `ByteInst::JsonStringify{indent, has_replacer}` — reject
    indent/replacer explicitly; accept only Obj-kind operand with a
    recorded static shape; emit the new op; push kind Str.

## Tests

11. RefVm/Clif/stencil/wasm execution pins (flat Obj, nested Obj
    field, string escaping, missing-field default), plus the
    registry-push needed when the module has JSON shapes for the
    new op (clif registry already merges).

Until this lands, D1 Errs explicitly at JsonStringify and D0 covers
the feature.
