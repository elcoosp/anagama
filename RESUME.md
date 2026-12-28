# RESUME — after Mac restart

_Last updated 2026-12-28 18:50 CET — checkpoint completed after restart; see
STATUS rows 1171-1175 and HANDOFF counts. Full gate green (lib 725, test262 42,
differential 52, corpus 496). Next swarm wave can start from this state._

_(Historical pre-shutdown notes below; all items were resolved after restart.)_

## Current head

- Repo: `/Users/adm/Documents/Repos/anagama`
- Branch: `pah61-async-complete`
- HEAD: `e25003a` (merge of `particle/d0-conformance-wave8`)
- Tree should be clean; no uncommitted state.

## What landed in this wave (merged, not yet gated green)

Merged branches:
- `particle/t0-equality-any3` (`e2bb065`): T0 dynamic loose equality, Any coercion safety, function source coercion, collection keys.
- `particle/d1-residual-wave8` (`94f1f07`): generic tagged unions (Str|Fn and multi-family), D0 string array-method restriction, D1 RegExp metadata fixes.
- `particle/node-builtins-depth8` (`17b48b3`): zlib/Brotli byte parity, StringDecoder, punycode, DH bit sizes/encodings, process backpressure, stream/events, readline/tty/worker_stubs.
- `particle/d0-conformance-wave8` (`6692902`): 7 Node-compared cases and fixes for Array.fromAsync laziness, RegExp groups/flags, Date zone/parse, Map getOrInsert, async generators, class static fields.

## Current verification state

`cargo fmt --all --check`, `whizzler clippy --workspace --all-targets -- -D warnings`, and `whizzler check --workspace` passed on the merged tree.

`cargo test -p anagama-lower-dyn --lib` FAILED 10 tests, all introduced/affected by the D1 residual wave 8 merge:
1. `d1_mixed_phi_and_arridx_store_errs` — old pin now lowers Ok.
2. `d1_union_local_err` — old pin now lowers Ok.
3. `d1_null_and_logical_pins` — `??=` pin now lowers Ok.
4. `d1_residual_wave7_strnull_family_and_gaps` — old Str|Fn Err pin now supported.
5. `d1_numstr_globals` — `D1 v0: kind inference did not converge (16 probe rounds)` (real regression).
6. `d1_object_errs` — `D1 internal: generic union without slots` (real error-path bug).
7. `d1_regexp_recorded_gaps_err` — error message changed for a recorded gap.
8. `d1_residual_wave5_captured_pair_params_and_phibool_unions` — `call of a non-function value unsupported`.
9. `d1_residual_wave_try_finally_and_union_returns` — same non-function call error.
10. `fuzz_security_tests::fuzz_parser_d0_d1_structured_programs` seed 98 — D1 emits invalid LIR `use of v34 before its definition` for `Object.keys({k: v0})`.

A fix request was sent to Subagent 119 (D1 residual agent) on its worktree branch `particle/d1-residual-wave8`; it may have produced a follow-up commit by the time the machine restarts. Check `git log --branch particle/d1-residual-wave8` and merge any follow-up commit. The worktree was left in place for this reason.

## Next steps after restart

1. Check if `particle/d1-residual-wave8` has a new commit after `94f1f07`; if so, merge it into `pah61-async-complete`.
2. Otherwise fix the 10 lower-dyn test failures above, updating old pins only where Node-correct behavior is now intentionally supported and fixing the real regressions.
3. Rerun the full gate:
   ```sh
   export PATH="$HOME/.whizzler/bin:$PATH"
   chmod -R u+w target
   cargo fmt --all --check
   whizzler clippy --workspace --all-targets -- -D warnings
   whizzler check --workspace
   whizzler test --workspace --lib
   whizzler test -p anagama-driver --test test262 --test differential --test corpus
   ```
4. Update `STATUS.md` (rows after 1170) and `HANDOFF.md` counts for this wave, then commit and push `pah61-async-complete`.
5. Remove worktrees after merge:
   `/Users/adm/.capy/work/anagama-particle-{t0-equality-any3,d1-residual-wave8,node-builtins-depth8,d0-conformance-wave8}`
   and preserve `rustc-ice-2026-12-22T11_20_14-87784.txt`.
6. Do not edit `LEDGER.json`.

## Known state before this wave

Previous pushed checkpoints:
- `35b8314` (wave 8 docs): workspace lib tests 717, test262 42, differential 49, corpus 496, full gate green.
