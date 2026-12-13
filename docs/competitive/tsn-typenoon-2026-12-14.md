# Competitive teardown: typenoon/tsn (2026-12-14)

Source: an independent deep-dive review of the public
`typenoon/tsn` repository (cloned and audited 2026-12-13/14),
cross-checked against this repo's own state. This note records
the verdict and the decisions taken in response. It is a
summary in our own words, not a republication of the review.

## Verdict

- **Not a copy.** Greps of their repo (docs/src/rt/tools/skills/
  lib) for this project's distinctive vocabulary (`stratum`,
  `interface hash`, `red-green`, `chained-id`, `image heap`,
  `live patch`, `layout migration`, `ledger`, `Verus`, `Kani`,
  `cage`, `zero_alloc`, `Perceus`, `copy-and-patch`, `aegraph`,
  `libwild`, `peregrine`, `oxide`, `ligature`, `Ibex`,
  `NOT-DOING`, `elcoosp`) return zero hits. Shared words
  ("census", "sealed") carry different meanings there.
- Their architecture doc (2026-12-07, Chinese) predates our v8
  (2026-12-11, private). Their §2 is a ledger of their own v1
  failures (556 bugs from dispersed representations) whose
  conclusion validates our seal/ladder/stratum-M design.
- **The real damage is brand**: the name `tsn`, the `tsn.build`
  domain, the GitHub org, and the "TS→native faster than
  Node/Bun" narrative were taken on 2026-12-13. crates.io and
  npm `tsn` are also occupied by unrelated packages.

## Their position (verified numbers from their committed raw benches)

- Solid: 28 pristine npm libs at 0.68× Node geomean (25/28
  faster), `pi` agent 40/40 e2e vs Node, excellent launch craft
  (install.sh, prebuilds, skills, llms.txt, raw-committed
  charts, ratchet gate).
- Achilles heel: compile time — `tsn` front 48.3s + 3.0GB RAM,
  then `make -j16 -O2` 182.2s for the pi binary (~230s total);
  census 20–26 min; watch mode recompiles everything; C backend
  via gcc/clang.
- Mixed perf: HTTP/SQLite wins vs Node but Bun wins item42,
  p99 4.6ms vs Node 1.8ms; hello-world loses to Go on time/RSS;
  strconcat worst row (550MB vs 105MB Node).
- Single-threaded, no live patch, no verifier story, runtime
  in C with a conservative stack scan.

## What remains our moat (no answer from them)

1. D-ladder: they reject eval/new Function/with/prototypes/WASM
   dynamic requires; D0 executes them. "Runs what tsn refuses."
2. Live patch (edit→patched ≤100ms target) vs full rebuilds.
3. Salsa + interface-hash early cutoff + stratum-M ABI.
4. Incremental in-process linking (peregrine/libwild direction).
5. Verified core (Verus roadmap) + cage/EPT + capsec.
6. Region-per-request GC + isolate pool, p99<1ms target.
7. Deterministic simulation + replay.
8. wasm32-wasi / edge targets (their explicit non-goal).
9. Oxide vertical integration building the seal.
10. Multi-core isolates (they are single-threaded).

## Decisions taken (2026-12-13)

1. **Rename everything to Kiln** (crates `kiln-*`, binary
   `kiln`, host symbols `kiln_*`, env `KILN_*`). `docs/
   ARCHITECTURE.MD` is NOT rewritten (binding historical spec);
   the mapping is recorded here and in STATUS.md.
2. **Adopt their pristine corpus approach** as a future gate
   row: upstream-intact libraries with byte-parity vs Node.
3. **Ship the uncontested wedge before their HN post**:
   (a) D-ladder executing their rejected constructs with
   byte-parity, (b) live-patch demo, (c) claims ledger with
   published losses.
4. Do not accuse publicly: there is nothing to attack and the
   convergence validates our design choices.
