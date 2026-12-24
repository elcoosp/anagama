# HANDOFF - Anagama

_Last updated 2026-12-24: PAH61 batch (parallel wave), the async
labeled-jump completion, and the follow-up defect-fix swarm on
`pah61-async-complete`._

## 1. Where the project stands

The tree is green. The blocking gate (fmt, clippy `-D warnings`, `cargo check`,
workspace lib tests 594, docs zero-width check) passes, and the driver
integration suites pass (test262 32, differential 26, corpus 496).

PAH61 ran a parallel wave: RegExp look-around/backreferences, D1 Error
`.cause`, a closure-capture shadowing fix, corpus round 50, test262
expansion, and T0-oracle groundwork. The async rewrite the wave left parked
is now completed and superseded: D0 runs async functions as native
resumable frames (STATUS row 1073, docs/async-frames.md), with `await`
suspending the frame and `try/finally`/labels/breaks as ordinary bytecode.

## 1b. Follow-up defect-fix swarm (2026-12-24)

See STATUS.md rows 1080-1093. The roster:

- T0 sealed function values (return summaries, default params) and boxed
  closures; D1 closure captures Phase 1/2 across RefVm/Cranelift/stencils/wasm
  (mutable/live captures and mixed capture kinds remain explicit Errs).
- D0 RegExp gaps (lookbehind, quantified captures, `v` sets, sticky,
  duplicate named groups); D1 globals parity; Node builtins Buffer/crypto/
  process fidelity.
- D0 object-model gaps, Proxy invariants/revoked corners and Function object
  surface, JSON edge parity, ES2024 builtin sweep, async generator hardening,
  and ESM/CJS module interop (circular modules, re-exports, require(esm)).
- Corpus round 51: 496 libs (441 run / 55 Err). Test262 driver suite: 32
  tests. `d0_module_interop_vs_node` is a multi-file Node comparison.
- Whizzler is installed in `.github/workflows/ci.yml` for cached clippy/
  check/test; local touch-rebuild of the driver measured ~7.5x faster.

## 2. What landed in PAH61

See STATUS.md rows 1053-1060. Highlights:

- RegExp: a bounded backtracking matcher for look-around/backreferences;
  the `regex` crate still handles everything it accepts.
- Error `.cause` in D1 with per-allocation tracking (recorded gaps remain:
  global payload, loops, mixed cause kinds, caught Error).
- Closure capture: an enclosing local shadowing a module-level function is
  now captured instead of silently resolving the global (found via
  lodash.ary).
- Corpus: 490 libs = 427 run / 61 Err / 2 recorded divergent runs. The new
  `diff` pin records the exact divergent output and asserts it still
  differs from Node, so fixing it forces a flip to `run`.
- test262: 18 D0 + 3 typed cases; a strict-mode non-writable assignment
  finding was corrected to a harness-fidelity note (Node runs the case as an
  ESM module, anagama as a script; with an explicit directive anagama throws
  correctly).
- Date.parse now coerces with ToString (String object parses, Symbol throws),
  test `d0_date_parse_tostring`.

Completed: the async labeled-jump rewrite. A labeled break/continue that
targets an awaited outer loop from nested loops now lowers to the outer
loop's flags plus break propagation (previously an explicit
"labeled break/continue in awaited loop unsupported" error). The chain keeps
nested continuations so each await costs exactly one microtask like Node,
and the D0 VM trampolines a near-limit seg0 call as a `Job::Seg0` microtask
(the seg0 arrow carries a `__await_seg0_` marker param), so 300-deep await
delegation stays under `MAX_CALL_DEPTH`. Tests
`async_labeled_jumps_from_nested_loops_convert`,
`d0-async-await-tick-order` and `d0_async_delegation_depth_trampoline`.

## 3. Sentinel allocation (keep disjoint)

| feature | codes |
|---|---|
| AbortController/Signal | `FEA4..FEAD` (contiguous) |
| TextEncoder/Decoder | `FEC0..FEC4` (+ prototype caches `FED3`, `FED4`) |
| EventTarget/Event | `FEC5..FECC` |
| URL/URLSearchParams | `FECD..FED2` |
| atob/btoa | `FED5`, `FED6` |

LoadBuiltin kinds: atob 52, btoa 53, TextEncoder 54, TextDecoder 55,
AbortController 56, AbortSignal 57, EventTarget 58, Event 59, URL 60,
URLSearchParams 61.

## 4. Integration lessons (for the next multi-agent wave)

- Agents that each add a builtin must not pick sentinel codes or
  `LoadBuiltin` kind numbers independently: allocate them centrally in the
  wave brief, or reconcile ranges in one pass afterwards.
- Range-based receiver-prefix lists (`FEA5..=FEA8` and friends) silently
  absorb a neighbour's code when one feature is renumbered. Prefer
  per-feature ranges and re-run the full lib suite after every renumbering.
- A `;` ending a `let recv_prefixed = ...` chain orphaned a closure and
  dropped URL accessors from the receiver path; clippy's "unused closure"
  warning was the only signal. Treat new warnings in merged branches as
  bugs, not noise.
- Parallel agents that die at a usage limit leave a mixed tree: every
  modified file must be triaged (compile, run its suite, keep or revert)
  before trusting anything.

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
- **RegExp engine**: look-around and backreferences run on a bounded
  backtracking matcher (can be exponential; the D0 step limit is the bound);
  v-flag set notation (nested classes, `&&`, `--`, property escapes) works on
  both the fast path and the backtracking engine, and `\q{...}` string classes
  lower to alternations on the fast path; string properties are explicit
  errors.
- **Async transform**: D0 runs async functions as native frames (await
  suspends the frame; try/finally, labels and breaks are ordinary bytecode),
  so microtask order matches Node, finally included. Past the call-depth
  bound the synchronous prefix is deferred (recorded trade). `for await...of`
  is desugared on D0 (async iterables preferred, steps awaited, iterator
  closed), and async generators run as frames with a request queue.
- **T0 oracle**: function expressions, arrows and nested function
  declarations run with boxed live captures (`ClosureNew`); calls through
  function values have no static return type (uses needing a concrete
  result, e.g. a bool-valued closure in a ternary condition, stay Err),
  rest/default parameters in nested functions are rejected, no `this` for
  ordinary methods, limited `Map`/`Set` construction from user iterators.
- **D1**: some union positions still explicit Errs (e.g. VoidNum into `Arr{Num}`);
  `.cause` is tracked for locals in straight-line code only (not globals, loops,
  mixed kinds on one payload, or caught Errors); no multi-line stack traces.
- **Compiled tiers**: `codePointAt` OOB tag is carried through locals/fields/
  elements/returns but not through direct Num call arguments or `Any`/`Union`
  F64 slots.
- **Class desugar**: `accessor x` auto-accessors (Node 26 rejects the syntax).
- **Proxy**: some exotic trap corners (invariant edge cases, revoked proxies
  in unusual positions) are partial. Function and Function.prototype
  property surfaces now match Node.
- **Intl**: not implemented (out of scope by decision).
- **Corpus pins**: every pinned Err is an honest recorded loss in
  `examples/corpus/manifest.json` with its exact substring; the `diff` state
  records a lib that runs but diverges, pinning the exact anagama output and
  asserting it still differs from Node.

## 8. Counts at handoff

- Claims: 883 (`LEDGER.json`, 0 dupes, PAH61 closeout + async frames)
- Crates: 25 in the 27 envelope
- Corpus: 496 libs (441 run, 55 pinned Err, 0 recorded divergent runs)
- test262: 32 driver tests (D0 Node-compared cases + typed skeleton + module interop)
- workspace lib tests: 594 (follow-up swarm included)
- Gate: fmt, clippy `-D warnings`, `whizzler check --workspace`, workspace lib
  tests, test262 32, differential 26, corpus 1 all pass on this tree.
