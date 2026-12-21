# HANDOFF - Anagama

_Last updated 2026-12-21 at `main` = `06741d3` (Batch PAH59)._

## 1. Where the project stands

`main` is green. The blocking gate (fmt, clippy `-D warnings`, `cargo check`,
workspace lib tests, docs zero-width check) passes, and the driver integration
suites pass (test262 29, differential 24, corpus 478 at PAH59).

This session ran 14 agent swarms. Thirteen were fully integrated and pushed
(each with STATUS rows and a LEDGER closeout claim). The fourteenth (PAH60) is
complete on its branches but **not integrated**.

## 2. The unfinished PAH60 wave (12 branches)

All twelve branches exist in the repo and contain verified, committed work:

| branch | commit | content |
|---|---|---|
| `swarm/pah60-textcodec` | `06abd8d` | TextEncoder/TextDecoder (WHATWG UTF-8) |
| `swarm/pah60-urlglobals` | `a205333` | URL / URLSearchParams |
| `swarm/pah60-atobb` | `d144632` | atob / btoa |
| `swarm/pah60-abort` | `b0a7876` | AbortController / AbortSignal |
| `swarm/pah60-eventtarget` | `c6f5f77` | EventTarget / Event |
| `swarm/pah60-performance` | `eb48515` | performance.now / timeOrigin |
| `swarm/pah60-asynceager` | `7d48d51` | await in if/for-init/for-update |
| `swarm/pah60-t0any` | `7cdf9d3` | T0 Map/Set any-dispatch, clear/forEach, spread |
| `swarm/pah60-d1err3` | `09ee118` | D1 Error stack cache/store, instanceof Object |
| `swarm/pah60-d1regexp7` | `f6236ad` | D1 undefined Str sentinel truthiness |
| `swarm/pah60-consoleinspect3` | `6a6e269` | console inspect round 3 |
| `swarm/pah60-corpus49` | `b29fb84` | corpus round 49 (484 libs) |

Ten of these pass in isolation. The problem is the sentinel space: five agents
independently added web globals and reused the same `0xFFFF_FE..` codes and the
same `LoadBuiltin` kind numbers (52+).

## 3. Exactly what is left in the PAH60 integration

The integration clone (if it survives) is
`/private/var/folders/qp/g5sz59qd7pd7dd9ghwn91h7r0000gn/T/opencode/anagama-int11`.
All 12 branches are merged there. State there:

- EventTarget/Event: reconciled, test passes.
- TextEncoder/TextDecoder: renumbered to `FEC0..FEC4` (plus cache keys
  `FED3`/`FED4`), but `TextEncoder.prototype.encode`/`encodeInto` still resolve
  to `undefined`. Check the `NewCallValue` and `builtin_dispatch` arms for
  `FEC0..FEC4` against `text_encoder_proto()`; one arm still references an old
  code.
- URL/URLSearchParams: constants renumbered to `FECD..FED2`, but
  `new URL(...).href` throws `URL method called on incompatible receiver`.
  Check `url_accessor_get`'s receiver brand against how `url_construct` stores
  it, and the `FECD..=FED0` receiver-prefixed ranges.
- `main` was NOT updated with any of this. Nothing in the wave is lost.

Sentinel allocation used in the clone (keep these disjoint):

| feature | codes |
|---|---|
| TextEncoder/Decoder | `FEC0..FEC4` (+ cache keys `FED3`, `FED4`) |
| EventTarget/Event | `FEC5..FECC` |
| URL/URLSearchParams | `FECD..FED2` |
| atob/btoa | `FEA4`, `FEA5` |
| AbortController/Signal | `FEA4..FEAC` (overlaps atob - tests pass, but re-audit) |

LoadBuiltin kinds assigned in the clone: atob 52, btoa 53, TextEncoder 54,
TextDecoder 55, AbortController 56, AbortSignal 57, EventTarget 58, Event 59,
URL 60, URLSearchParams 61.

## 4. How to resume the PAH60 integration

1. Re-clone the repo to an accessible path (the main checkout can be unreadable
   to the shell sandbox; see section 6):
   `git clone /Users/adm/Documents/Repos/anagama <tmp>/int`
2. Copy the gitignored toolchain for typed tests:
   `mkdir -p <tmp>/int/tools && cp -R /Users/adm/Documents/Repos/anagama/tools/tsgo-dist <tmp>/int/tools/tsgo-dist`
3. Cherry-pick the 12 `swarm/pah60-*` commits (or reuse the existing clone),
   resolving the shared test-module conflicts by keeping both tests.
4. Finish the TextEncoder and URL wiring described in section 3.
5. Run the gate (section 5). Only then push:
   `git push origin HEAD:refs/heads/pah60-integrated`, then in the real repo
   `git merge --ff-only pah60-integrated`.
6. Add STATUS rows 1027+ for PAH60 and a LEDGER closeout claim, update the
   milestone line, then remove the branches/worktrees.

Alternative if the sentinel work stays painful: land only the ten branches that
already pass (atob, abort, eventtarget, performance, eager awaits, T0 Map/Set,
D1 Error, D1 RegExp, console inspect, corpus 49) and defer TextEncoder and URL.

## 5. Gate commands

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo check --workspace
cargo test --workspace --lib
cargo test -p anagama-driver --test test262 --test differential --test corpus
python3 - <<'PY'   # docs zero-width check (see .github/workflows/ci.yml)
...
PY
```

Rules: every check reports ALL failures in one run (never fail-fast); at most 3
fix rounds, then descope or escalate in STATUS.md; at most 5 blocking checks.

## 6. Environment gotchas

- **macOS sandbox on `~/Documents`**: the shell sandbox intermittently loses
  read access to the repo (`Operation not permitted`). Workarounds that worked:
  run git/cargo through Rex (`rex run -s rolling-summit --wait --keep-open --
  bash -lc "..."`), or clone the repo into the approved temp dir and work there.
  Do not move the session out of its workspace (`session.move`) to fix it.
- **Shared CARGO_TARGET_DIR across worktrees is unsafe**: cargo can reuse another
  checkout's compiled rlibs and produce bogus builds. Each agent/worktree must
  use its own `target/`.
- **Subagent commits**: the sandbox often denies `.git` access inside a
  worktree, so agents leave changes in the worktree; commit them from the
  orchestrator (via Rex if needed).
- `tsgo` lives at `tools/tsgo-dist` (gitignored). Typed test262 cases fail
  without it in a fresh clone.
- `cargo fmt --all` is repo-wide: revert unrelated pre-existing formatting drift
  in files you did not mean to touch.

## 7. Known long-term subsets (recorded in STATUS.md)

These are deliberate, documented gaps, not regressions:

- **String representation**: `Value::Str` is UTF-8-backed, so lone surrogate
  halves are unrepresentable (reads yield the whole scalar or `""`; JSON
  stringify yields U+FFFD where Node keeps the lone half).
- **RegExp engine**: no lookaround or backreferences (`regex` crate); `v`-flag
  set notation not implemented.
- **Async transform**: some labeled jumps from nested loops to an outer awaited
  loop remain errors; microtask interleaving order across independent chains can
  differ from Node.
- **T0 oracle**: no closures, no `this` for ordinary methods, limited `Map`/`Set`
  construction from user iterators, no WeakMap/WeakSet.
- **D1**: some union positions still explicit Errs (e.g. VoidNum into `Arr{Num}`,
  arbitrary `.cause` values); no multi-line stack traces.
- **Compiled tiers**: `codePointAt` OOB tag is carried through locals/fields/
  elements/returns but not through direct Num call arguments or `Any`/`Union`
  F64 slots.
- **Class desugar**: `accessor x` auto-accessors (Node 26 rejects the syntax);
  some `super` logical/update forms.
- **Proxy**: `@@hasInstance` interactions and some exotic trap corners are
  partial.
- **Intl**: not implemented (out of scope by decision).
- **Corpus pins**: every pinned Err is an honest recorded loss in
  `examples/corpus/manifest.json` with its exact substring.

## 8. Counts at handoff

- Claims: 879 (`LEDGER.json`, 0 dupes, PAH59 closeout)
- Crates: 25 in the 27 envelope
- Corpus: 478 libs (341 run, 137 pinned Err)
- test262: 286 D0 cases + 67 typed cases
- lower-dyn lib tests: 364 at PAH59
