# TypeOracle go/no-go: tsrs in-process vs tsgo subprocess (Q1 row)

Date: 2026-12-11. ADR-31 wants tsrs in-process as dev oracle, tsgo as
reference (tsgo wins disagreements). Question: adopt tsrs now, in-process?

## Evidence (measured this session)

- **Availability**: `tsrs` is not on crates.io (checked: tsrs,
  typescript-rust, oxc-tsrs all NOT FOUND). It is published to npm
  (`tsrs@7.1.0-rc.3`, binary reports `Version 7.1.1-rc (tsrs 7.1.0-rc.3,
  microsoft/TypeScript@752806420946)`); its Rust crates (`tsrs_checker`,
  `tsrs_api`, ...) exist in the oxc-project/tsrs git repo, versioned
  0.20.x-0.24.x and fast-moving (last push 2026-12-03 per registry mirrors).
- **Drop-in oracle behavior**: `tsrs` accepts the same declaration-emit
  invocation our `TsgoOracle` uses. On all 10 example programs in
  `crates/anagama-driver/examples/ts`, tsrs and tsgo 7.0.2 produce
  **byte-identical `.d.ts` output (10/10)**.
- **Speed probe** (single-run, noisy, indicative only): declaration emit
  for a probe file ~60ms (tsrs) vs ~80ms (tsgo) wall including process
  startup on this macos-arm64 host. No claim beyond "same class".
- **Zero-code adoption path**: `TsgoOracle::find()` already honors
  `ANAGAMA_TSGO`; pointing it at the tsrs binary works today with no code
  change (verified by the probe above using the identical flags).

## Decision

- **GO**: tsrs as an interchangeable *subprocess* dev oracle (same seam,
  same serialized dump). Operators may set `ANAGAMA_TSGO=<path-to-tsrs>`.
  Recorded oracle source strings already distinguish the two in
  explain/LEDGER output.
- **NO-GO (deferred)**: in-process `tsrs_*` crate dependency. Git-only,
  fast-moving 0.2x API, no crates.io release to pin; violates our
  exact-pin policy (LEDGER) until published. Revisit when tsrs cuts a
  stable crates.io release; the TypeOracle trait means adoption is then
  a one-adapter change.
- tsgo 7.0.2 remains the **reference** oracle (ADR-31: tsgo wins
  disagreements). Note the version skew: tsrs-rc.3 ports TS 7.1 while our
  pinned tsgo is 7.0.2 — the 10/10 agreement was measured across that skew.
