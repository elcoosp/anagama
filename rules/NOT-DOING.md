# NOT-DOING — binding non-goals

Moving an item off this list requires a dated trade naming what is removed instead (ADR-46).

> Session-scoped entries below dated 2026-12-11 (M0/M1) record the constraints in force for
> that session. Later trades supersede them where noted; current capability state lives in
> `HANDOFF.md` and `STATUS.md`.
>
> **Dated trade 2026-12-29:** D0/D1 dynamic tiers and the `anagama-npm` resolver have
> landed since the 2026-12-11 entries; those session bullets are retained as the decision
> record. Full official test262 vendoring, GC integration into the T0/D0 heaps, N-API, and
> an alternate backend remain off the doing-list.

- **No JIT in the D1 pre-1.0 tier.** D1 is AOT/boxed when it lands; a baseline-JIT
  seam stays open at zero cost, but no JIT work ships pre-1.0. (2026-12-11, M0/M1)
- **No N-API / native addons pre-1.0.** Exotic tail goes through FFI seam primitives
  (ADR-43/51), never N-API hosting. (2026-12-11, M0/M1)
- **No custom backend** unless the ADR-11 gate fires: Cranelift and Forge-IR both
  miss targets by >20% attributable to codegen. Cranelift is the default. (2026-12-11, M0/M1)
- **No product/market work.** No pricing, launch, segmentation, or GTM artifacts;
  oxide is an integration contract, not a market play (v8 §0). (2026-12-11, M0/M1)
- **No GC this session (M0/M1).** Numeric/stack subset only; allocations in the
  Cranelift host runtime are process-lifetime leaks, labeled as such. Object model
  + GC is Q4 (ADR-8). No fake GC. (2026-12-11, M0/M1)
- **No dynamic D-tier implementation this session** (no D0/D1/DynModule). Placement
  is classified and recorded; execution of D code waits for its roadmap rows. (2026-12-11, M1)
  - **Dated trade 2026-12-11 (Q1 row 3):** a D0 *skeleton* (bytecode interp over the
    numeric/control subset, differential-tested) moves ONto the doing-list as the next
    row — decision in `docs/test262-d0-decision.md`. In exchange, full official
    test262 vendoring moves OFF the doing-list (skeleton subset harness only until
    D0 exists). D1, DynModule breadth, and GC remain not-doing.
- **No npm resolver this session.** ADR-51 lands later; M1 has no resolver code. (2026-12-11, M1)
- **No LLVM in the sandbox.** LLVM feature stays OFF; Cranelift default; everything
  links locally V8-free/LLVM-free. (2026-12-11, M0)
