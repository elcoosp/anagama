# test262 skeleton + D0 decision (Q1 row, §8 Q2 entry)

Date: 2026-12-11.

## test262 skeleton (landed)

`crates/anagama-driver/tests/test262.rs`: 18 self-contained cases in test262
conventions (expected printed value per case), each run three ways —
Node on tsgo-compiled JS (oracle), T0, and Cranelift (call result) —
and required to agree fully. Result: **18/18 pass**.

This is explicitly NOT the official test262 suite: no vendored checkout
(~1GB, adoption deferred — see trade below). The skeleton found a real
compiler bug on first run: bitwise/shift results stayed i64 in LIR
instead of converting back to number (f64); fixed in anagama-lir lowering
(TO_NUM_I materialization), regression-pinned by the `bitwise` case.

Official test262 adoption is gated on the D-tier (ADR-50/53): the sealed
subset cannot run most of the suite by construction.

## D0 decision: GO for a D0 skeleton as the next row

ADR-49/50 commit to a unified runtime with D0 (bytecode interp, tagged
values) as the dynamic oracle. Decision: **GO** for a D0 skeleton next
session — a `anagama-lower-dyn`-adjacent minimal bytecode interpreter over
the existing LIR substrate for untyped numeric/control JS subset, with
the test262 skeleton as its first differential harness (Node oracle).

Dated trade (ADR-46, recorded in rules/NOT-DOING.md): D0 skeleton enters
the doing-list; **full official test262 vendoring leaves it** (subset
harness only until D0 exists). NOT-DOING's "no dynamic D-tier this
session" (M1) is lifted only for the D0 skeleton row, not for D1, GC,
or the npm resolver.

## Update 2026-12-11 (D0 broaden row): shape transitions in, closures deferred

- **Shape transitions: implemented** (skeleton model). FieldSet on an unknown
  field appends it to the object's shared shape definition and pads the
  object's fields with void; aliases observe the new field through the
  shared shape table, and missing reads yield undefined — matching Node on
  the divergent-add cases in the harness. Divergence from real hidden-class
  transitions (shape identity is not preserved) is documented in
  `anagama-lower-dyn`.
- **Closures: DEFERRED** (decision, not oversight). Function values need
  environment capture in the D0 value model and interact with the shape
  system; ADR-17's defunctionalization is the sealed-tier answer and D1
  will need closure conversion regardless. D0 cases needing closures are
  excluded from the skeleton corpus explicitly. Revisit after D0 broadening
  (next rows) with a create-closure/call-indirect design.
- String indexing (`s[i]`, `s.length`) implemented in D0.
