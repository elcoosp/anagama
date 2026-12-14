# Forge-IR adaptability spike (Q1 row 1) — NO-GO / deferred, with evidence

Date: 2026-12-11. Question (ARCHITECTURE.md §8 Q1, ADR-11): can LIR lower to
Forge-IR as the release-candidate backend, without growing a second IR?

## Finding: the artifact is not available in this environment

- crates.io `forge-ir` 1.0.4 exists but is an unrelated OpenAPI IR
  ("OpenAPI Forge intermediate representation", WIT-mirrored API types).
  It is not the Forge compiler backend of ARCHITECTURE §9.
- No Forge compiler repository exists under the local workspace
  (`/Users/adm/Documents/Repos` searched: `cv-forge` is an unrelated web
  project; no `forge` compiler crate, no aegraph/Forge-IR sources).
- Therefore no code-level adaptability test was possible. Per ADR-46
  (real seams only, no lookalike modules), no `anagama-cg-forge` lookalike
  IR was created. The crate slot stays deferred in
  `workspace-architecture.json`.

## Adaptability assessment (paper, against ADR-11's Forge-IR description)

Our LIR (32-byte insts, block params, const/string/arg pools, shapes table)
maps onto what ADR-11 requires of a Forge-IR lowering: fixed-size insts are
a plus (no variable operands to re-encode), block params avoid phi
translation, and pools already isolate literals. The open risks are the
ones ADR-11 itself flags and a paper spike cannot settle: (a) whether
Forge-IR's ten-program parity class (geomean ~1.07x LLVM, self-reported in
§9) holds on *our* kernels (fib/nbody/object/union/JSON rows), (b) whether
its aegraph extraction accepts our block-param CFG without a second IR
pass, (c) compile-CPU ratio vs Cranelift on the bench corpus.

## Decision

NO-GO for now (not a rejection of Forge-IR): stay on Cranelift 0.138.1 as
the release backend; keep `anagama-cg-forge` deferred. Re-run this spike when
the Forge repository is available in-environment. Exit criterion for the
re-run: lower the bench corpus LIR to Forge-IR, run it, and record
compile-time + steady-state vs Cranelift in LEDGER (same liveness and
A/A-noise discipline as the stencil row: stencil compile was 4.4us vs
Cranelift 55.1us median on the fib module, which is the bar a T2 backend
must also clear on compile time, not just runtime).
