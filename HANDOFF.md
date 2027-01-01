# HANDOFF - Anagama

_Last updated 2026-12-27: PAH61 batch, async labeled-jump completion, the
follow-up defect-fix swarm, the limits-resolution wave, the Q13-D0
breadth/coverage/fuzz expansion, the D0 feature-completion wave, and corpus
round 55 (all 496 libs running), plus the D1/T0/builtins/conformance wave
on `pah61-async-complete`._

## 1. Where the project stands

The tree is green. The blocking gate (fmt, clippy `-D warnings`, `cargo check`,
workspace lib tests 743, docs zero-width check) passes, and the driver
integration suites pass (test262 43, differential 53, soak 8, security 5,
corpus 496).

PAH61 ran a parallel wave: RegExp look-around/backreferences, D1 Error
`.cause`, a closure-capture shadowing fix, corpus round 50, test262
expansion, and T0-oracle groundwork. The async rewrite the wave left parked
is now completed and superseded: D0 runs async functions as native
resumable frames (STATUS row 1073, docs/async-frames.md), with `await`
suspending the frame and `try/finally`/labels/breaks as ordinary bytecode.

## 1c. Limits-resolution wave (2026-12-25)

See STATUS.md rows 1094-1105. Highlights: D1 closure Phase 3 (mutable/live
captures, union capture kinds, function identity), T0 rest/default params,
method `this`, Map/Set user iterators and `.call`/`.apply`/`.bind`, compiled
codePointAt OOB tags through call arguments/Any slots, D0 top-level await,
`import.meta`, `new.target`, rejected/transitive TLA and dynamic-import
ordering, collision-free lone-surrogate strings, lazy proxy iterators,
`new Function`/eval scope, globalThis/builtin surface, typed-array globals,
RegExp property escapes (including emoji string properties), JSON edge
parity, and Corpus 454 run / 41 Err / 1 recorded diff. Workspace lib tests
602; test262 33; differential 29. A residual-limits wave then added
BigInt64Array/BigUint64Array, DataView, shared typed-array buffers,
TypedArray sort/copy methods, compiled `typeof Any`/scalar-union equality
with dynamic `any` method calls, concurrent dynamic-import/TLA ordering,
u/v lone-surrogate regex preservation, D1 nested VoidNum arrays and NumStr
throws (STATUS rows 1106-1109). Workspace lib tests 606; differential 32.
A further seven-agent swarm added D0 Error stack frames, collision-free
RegExp surrogate/unicode parity, D1 row/field/try/catch structure support,
`import.meta`/async-cycle edges, sealed LIR NaN-boxed dynamic Any values,
DataView Float16 and typed-array conversion checks, and Corpus round 52 at
472 run / 21 Err / 3 diff (STATUS rows 1110-1116). Workspace lib tests 615;
test262 34; differential 34. An eight-agent feature/limits swarm then added
Q15 source spans + source maps, Q15 coverage/profiler CLI modes, Q14
deterministic fuzz/security hardening, Q8 npm promotion/@types discovery,
and further D1/module/RegExp/TypedArray parity fixes (STATUS rows
1117-1124). Workspace lib tests 657; test262 38; differential 37. A final
breadth swarm then added Node builtin breadth (events/util/stream/fs/path/os),
Q15 coverage report renderers, Q14 fuzz expansion, D1/T0 stack frames, Q13 D0
compatibility breadth, D0 residual parity and a corpus object-inspect flip
(STATUS rows 1125-1131). Workspace lib tests 678; test262 38; differential 37;
corpus 496 (474 run, 19 pinned Err, 3 diff). A final D0 feature-completion
wave added optional chaining/nullish coalescing, destructuring, do-while/
for-of assignment control flow, boxed-primitive/Date/Map/Set builtin
residuals, subclass/Promise species semantics, extended Node builtins,
with/eval scoping and async-generator delegation (STATUS rows 1132-1139),
bringing corpus to 490 run / 4 pinned Err / 2 diff (row 1140). A follow-up
corpus pass added function-object Object.assign copies, string replace
callbacks, persistent CJS module aliases, custom test/exec dispatch and
Function.call/apply composition, reaching 494 run / 0 pinned Err / 2 diff
(row 1141). A four-agent final wave added Q concurrency capture isolation,
lodash.template nested Function-template relocation, a second Node builtins
depth pass and D1 residual structure/union fixes (rows 1142-1145), reaching
all 496 corpus libs running with no Err or diff pins (row 1146). A further
four-agent wave added D1 throw/exception cell support, T0 concrete function
type propagation, Node builtins depth 3 (SHA-512/crypto sign/util inspect/fs
error codes/streams/timer aborts) and 33 D0 conformance cases with Proxy,
descriptor, class-field and Symbol fixes (rows 1147-1150). Workspace lib
tests 685; test262 40; differential 40. A further four-agent wave added D1
residual wave 4 (NumStr arrays, three-way unions, JSON/module rows and
function throws), T0 function-type edges (unions, constructors, call
signatures plus npm declaration parsing), Node builtins depth 4 (events once
wrappers, util.inspect options, stream prototype/pipe, crypto error/copy
edges, fs callbacks, URL parse, timers scheduler), and HTML coverage reports
(`--coverage=html`, `--coverage-html`, `--coverage-out`), with D0 harness
keep-await parser alignment (rows 1151-1155). Workspace lib tests 689;
test262 41; differential 42. The next four-agent wave added T0 dynamic/`any`
function values, 62 D0 Node-compared conformance cases plus runtime fixes,
D1 residual wave 5 row/capture widening, and Node builtins depth 5 with
util/events/stream/crypto/fs/URL/timers/os extensions (rows 1156-1160).
Workspace lib tests 696; test262 42; differential 44. A further four-agent
wave added T0 dynamic function arithmetic/comparison/typeof/Object.keys,
D0 conformance wave 6 (object-literal super, normalize, RegExp symbol methods,
JSON.rawJSON/reviver context, Date edges), D1 residual wave 6 mixed pair
families and checked-get JSON/ArrCall, and Node builtins depth 6
(stream promises/async-from, AES-GCM/KDF/DH, events/timers/process)
(rows 1161-1165). Workspace lib tests 705; test262 42; differential 46. The
following four-agent wave added D1 residual wave 7 (Str|Null union and
checked-get edges), D1 RegExp parity (captures, null match, function
replacers, dynamic constructors), Node builtins depth 7 (process/util/stream/
events/crypto/Diffie-Hellman plus string_decoder/punycode/zlib), and D0
conformance wave 7 (Array.fromAsync order, raw JSON reviver source, module-kind
harness, 14 new cases) (rows 1166-1170). Workspace lib tests 717; test262 42;
differential 49. A fourth wave added T0 dynamic loose equality/Any coercion,
D1 generic tagged unions and RegExp metadata fixes, Node builtins depth 8
(zlib/Brotli/StringDecoder/punycode/DH/process/stream/tty stubs), and D0
conformance wave 8 (lazy Array.fromAsync, RegExp groups/flags, Date zones,
Map getOrInsert, async-generator return/class static fields) (rows 1171-1175).
Workspace lib tests 725; test262 42; differential 52. A fifth wave added D1
union fn calls/RegExp wave-2 gaps, Node builtins depth 9 (zlib-rs/DH/process/
stream/readline), D0 conformance wave 9 (RegExp accessors, resizable
ArrayBuffer, Iterator.concat, Function.length), and security/fuzz hardening
(parser nesting bound, JSON hook depth bound, new deterministic fuzz coverage)
(rows 1176-1180). Workspace lib tests 742; test262 43; differential 53. A product/security/soak
wave added release docs/CLI help, a threat model with path/resolver/JSON/
regex/limit hardening and adversarial security tests, and deterministic
cross-tier soak tests that fixed D1 catch dispatch and T0 RT-heap union fields
(rows 1181-1184). Workspace lib tests 743; test262 43; differential 53; soak
8; security 5. Wave 12 added the reproducible Node-vs-Anagama benchmark harness,
fixed native AOT console.log argument joining and the D1 per-call frame leak
(13.5 GiB -> 6.3 MiB on fib, 1.71s -> 0.08s), with an independent blind review
reporting no blockers; workspace lib tests 745 (row 1185). Wave 13 fixed console.log
empty-arg separation across T0/RefVm/native and arbitrary D1 arity, with a blind
review catching and fixing the LIR/native gap; workspace lib tests 747 (row 1186).
Wave 14 fixed `console.log` of an `any` holding null on LIR/Clif/native; blind review
found no blockers; workspace lib tests 748 (row 1187).
Wave 15 added LIR `PRINT_DYN` for any-typed primitives and arrays on RefVm/Clif,
with a blind-review array-slot parity fix; workspace lib tests 749 (row 1188).
Wave 16 integrated a three-agent swarm (D1 array/object print breadth, T0 any
return verifier fix, D0 conformance wave 10), with a blind-review D1 block
termination defect fixed before landing; workspace lib tests 754, differential
54 (row 1189).
Wave 17 fixed `String.prototype.split` ToUint32 limit ordering for undefined
separators; blind review verified 44 split cases; workspace lib tests 754
(row 1190).
Wave 18 integrated a three-agent swarm (D1 PhiBool/checked-get JSON returns,
D0 Math.pow/round/toExponential/radix conformance, T0 dynamic `.length` and
numeric-key access); blind reviews caught and fixed toExponential dispatch and
rounding plus std pow/round edges; workspace lib tests 757, test262 43,
differential 54, corpus 1, soak 8, security 5 (row 1191).
Wave 19 added D0 spec-order property descriptors (non-object rejection,
inherited/getter fields, callable get/set, defineProperties pre-validation),
D1 optional chaining/`??` over union families with static-non-null dead-region
handling, and T0 dynamic array length assignment through `any`; blind review
caught and fixed the NumStr undefined-arm and dead-RHS off-by-one; workspace
lib tests 759, test262 43, differential 54, corpus 1, soak 8, security 5
(row 1192).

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

- **String representation**: lone surrogate halves survive via a
  collision-free internal escape encoding, including literals, JSON, string
  methods, regex, iteration and encoders. RegExp subjects containing lone
  surrogates route through cached raw UTF-16 backtracking (no Plane 15
  sentinel collision); v-flag string class set operations remain explicit
  Errs.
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
- **T0 oracle**: nested function expressions/arrows/declarations, rest and
  default parameters, ordinary-method `this`, `.call`/`.apply`/`.bind`,
  Map/Set construction from user iterators, propagated function-value return
  types, and dynamic `any` function values through locals/params/fields/
  arrays/returns/indirect calls are supported; dynamic arithmetic/comparison,
  `typeof`/equality, optional-parameter handling and `Object.keys` over
  dynamic fields use T0-only ops that sealed LIR rejects explicitly.
- **D1**: mutable/live captures, union capture kinds, VoidNum array leaves
  (including nested literal and local-row widening, indexOf/includes and
  JSON), NumStr closure returns/arguments/throws, object fields, module-global
  and call-result/param rows, NumStr JSON and captured pair-backed cells are
  supported; remaining explicit Errs include incompatible mixed capture/call
  families without a shared representation, PhiBool function returns,
  non-NumStr checked-get JSON and `ArrCall` on `ArrIdx`. `.stack` is the Node
  first line only in D1/T0; D0 includes up to ten `at <name>` frames without
  source spans.
- **Compiled tiers**: `codePointAt` OOB tags propagate through locals/fields/
  elements/returns, direct Num call arguments and `Any`/`Union` F64 slots;
  `Any` and mixed scalar unions use NaN-boxed dynamic values with runtime
  `typeof`/equality/`Object.is`/indexing and method dispatch across
  RefVm/Cranelift/patch. Function values remain T0-only.
- **Class desugar**: `accessor x` auto-accessors (Node 26 rejects the syntax).
- **Proxy/Function**: trap invariants, revoked positions, lazy array
  iterators, Function/Function.prototype surface, `new Function`/eval global
  scope and inferred names match Node in the covered D0 cases. Typed arrays
  cover Int8..Float64, Float16Array, BigInt64Array/BigUint64Array and
  DataView (including Float16 methods).
- **Intl**: not implemented (out of scope by decision).
- **Corpus pins**: every pinned Err is an honest recorded loss in
  `examples/corpus/manifest.json` with its exact substring; the `diff` state
  records a lib that runs but diverges, pinning the exact anagama output and
  asserting it still differs from Node.

## 8. Counts at handoff

- Claims: 883 (`LEDGER.json`, 0 dupes, PAH61 closeout + async frames)
- Crates: 25 in the 27 envelope
- Corpus: 496 libs (496 run, 0 pinned Err, 0 recorded divergent runs)
- test262: 43 driver tests (D0 Node-compared cases + typed skeleton + module interop)
- workspace lib tests: 759 (wave 19 D0/D1/T0 additions included)
- Gate: fmt, clippy `-D warnings`, `whizzler check --workspace`, workspace lib
  tests, test262 43, differential 54, soak 8, security 5, corpus 1 all pass.
