# RULES — TS-Native Engine (Anagama)

Binding process law (ADR-46). Budgets are trades, not limits: exceeding one
means naming what matters less and removing it in the same change.

## Scope

- `docs/ARCHITECTURE.md` (v8) is the binding spec. Do not rewrite or "improve" it;
  changes are new dated ADRs only, with an implementer and a date.
- `rules/NOT-DOING.md` binds. Moving an item to the doing-list requires a dated
  trade removing something else.
- Only implemented specs bind. Real seams only: real oxc, real tsgo, real
  Cranelift, real salsa. No lookalike seam modules, no mocked pipeline
  presented as done, no `todo!()`/`unimplemented!()` in shipped paths.

## Budgets (trades)

- Blocking checks: <= 5, <= 60 s total. A 6th deletes one in the same change.
- Source files: <= 1500 lines (generated exempt; built, not committed).
- This file: <= 700 words.
- Crates: <= 27 (`workspace-architecture.json`). A 28th deletes one.
- Compile time per commit: one-line rebuild <= 15 s; test-changed <= 30 s;
  blocking gate <= 60 s. A regression is a named P0 in `STATUS.md`.

## Loop shape

- Every check reports ALL failures in one run. Fail-fast is banned.
- Fix loops: <= 3 rounds, then escalate or descope in `STATUS.md`.
  Never "iterate until green".
- Agents remove apparatus freely. Adding any check, script, registry,
  config, or doc requires explicit human approval: list it in `STATUS.md`
  approval requests; do not add it.
- Delete, don't deprecate (no compat shims pre-1.0). Nothing generated at
  runtime that could be built ahead.

## Ratchet (machine-readable, in-repo)

- `STATUS.md`: milestone front matter + handoff log.
- `LEDGER.json`: claims (each with a source marker), deps, perf baselines.
- `workspace-architecture.json`: crate envelope, category, keep/defer.
- No PR-body scoreboards. Losses are published next to wins.
- Perf claims require an A/A noise floor measured first (ADR-47);
  instructions-retired/cycles preferred, wall time secondary with liveness checks.

## Correctness

- T0 (TIR interpreter) is the semantic oracle; every tier/backend is
  differential-tested against it and against Node on generated corpora.
- TIR -> LIR -> backend. Never TIR -> backend directly (ADR-11).
- Consume resolved types only (ADR-31); never re-evaluate type-level computation.
- Latest stable deps, pinned exactly in `Cargo.lock` + `LEDGER.json`. No stale pins.
