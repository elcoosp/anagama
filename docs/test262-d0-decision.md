# test262 skeleton + D0 decision (Q1 row, §8 Q2 entry)

Date: 2026-12-11.

## test262 skeleton (landed)

`crates/tsn-driver/tests/test262.rs`: 18 self-contained cases in test262
conventions (expected printed value per case), each run three ways —
Node on tsgo-compiled JS (oracle), T0, and Cranelift (call result) —
and required to agree fully. Result: **18/18 pass**.

This is explicitly NOT the official test262 suite: no vendored checkout
(~1GB, adoption deferred — see trade below). The skeleton found a real
compiler bug on first run: bitwise/shift results stayed i64 in LIR
instead of converting back to number (f64); fixed in tsn-lir lowering
(TO_NUM_I materialization), regression-pinned by the `bitwise` case.

Official test262 adoption is gated on the D-tier (ADR-50/53): the sealed
subset cannot run most of the suite by construction.

## D0 decision: GO for a D0 skeleton as the next row

ADR-49/50 commit to a unified runtime with D0 (bytecode interp, tagged
values) as the dynamic oracle. Decision: **GO** for a D0 skeleton next
session — a `tsn-lower-dyn`-adjacent minimal bytecode interpreter over
the existing LIR substrate for untyped numeric/control JS subset, with
the test262 skeleton as its first differential harness (Node oracle).

Dated trade (ADR-46, recorded in rules/NOT-DOING.md): D0 skeleton enters
the doing-list; **full official test262 vendoring leaves it** (subset
harness only until D0 exists). NOT-DOING's "no dynamic D-tier this
session" (M1) is lifted only for the D0 skeleton row, not for D1, GC,
or the npm resolver.
