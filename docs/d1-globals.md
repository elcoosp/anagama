# D1 globals — design note (not implemented)

Status: design note only (Batch EI row 388). D1 currently
Errs on LoadGlobal/StoreGlobal/LoadGlobalCapture bytecode
(unsupported-bytecode default). This note records what a
minimal slice would require.

## Current state

- D0: top-level VarDecl/FnDecl names live in
  `DynModule.globals` (name list); DynVm owns a globals Vec;
  nested closures read/write them live; TDZ sentinel until
  declaration runs.
- D1: per-function locals arrays only. LIR has no globals
  section; LirModule carries shapes/functions only.

## Minimal slice (hypothetical)

1. Module-level globals array allocated in main's prologue
   and passed/stored somewhere every fn can reach. Options:
   (a) a reserved locals slot convention (slot -1 via a
   well-known global pointer global variable in each fn —
   LIR has no mutable globals; Clif can emit gv0-style
   globals but stencil/wasm cannot match cheaply);
   (b) first fake parameter carrying the globals array ptr
   (changes every call site + signature — invasive);
   (c) host-backed globals via HOST_IO-style ops (new LIR
   ops across 5 backends — the expensive honest path).
2. Kind tracking per global: unanimous-kind inference across
   all Load/Store sites (two-pass, like Obj params), TDZ
   becomes zero-init read (recorded divergence, cf. D1 TDZ
   NO-GO).
3. FnDecl globals (nested function declarations at top
   level) stay out: they need closure/global binding cells.

## Corpus census (Batch FD probe, 2026-12-13)

Scripted census: all 115 D0_CASES sources run through
`--tier d1` (release binary). Only 6 pass outright;
65 are blocked specifically on globals bytecode
(58 StoreGlobal, 5 LoadGlobal, 2 LoadGlobalCapture —
first-hit classification), 44 on other surfaces
(closures/objects/try/etc.). Globals are the single
largest D1 blocker in the corpus, which strengthens the
case for option (c) host-backed ops (or (b) with eyes open)
when prioritized — the census says the feature unblocks
more programs than any other single D1 slice.

## Why deferred

Option (a) breaks stencil/wasm parity (no mutable globals);
(b) recompiles every signature for a subset feature;
(c) is a 5-backend op addition. The honest slice is (c) or
nothing; D0 serves global-using programs today. Revisit if
a program class needs serialized globals in compiled tiers.
