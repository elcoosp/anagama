# Async frames: a native suspension design

_Status: implemented for D0 (STATUS row 1073). Design dated 2026-12-23;
supersedes the promise-chain segment desugar described in STATUS rows
1025/1003/1062 for the D0 tier._

## Problem

Async functions are currently lowered in the syntax layer
(`async_desugar`) by CPS-transforming the body into promise chains: every
`await` splits the function into segment arrows, every segment boundary is a
`Promise.resolve(x).then(next)` reaction, and loops allocate a fresh arrow
invocation per iteration. Returns cross segments through two shared
completion cells and a guard at the top of every arrow.

Consequences recorded in STATUS/HANDOFF:

- Microtask interleaving differs from Node at some boundaries (try/finally
  continuations; a break out of a loop with an inlined rest).
- `await` in some expression positions is an explicit error ("await in
  branch position", "await in logical assignment"), because the splitter
  understands statements, not arbitrary expression positions.
- Extra work per await: one arrow, one `Promise.resolve`, one `.then`, one
  derived promise, plus completion-cell bookkeeping. A loop with an await
  allocates per iteration.
- Deep `await f(...)` delegation nests native Rust frames, which is why the
  VM grew a seg0 trampoline (`Job::Seg0`) to bound it.

## Goals

1. Node-exact ordering for `finally`, `break`/`continue` (labeled included),
   `return`, and `throw` across awaits.
2. One promise per async call and one promise reaction per `await` - the
   same allocations Node makes - and O(1) per loop iteration.
3. `await` valid in any expression position.
4. No growth of the Rust stack with await depth; a bounded trampoline only
   for the synchronous prefix, as Node's own recursion is bounded.
5. Keep the non-D0 tiers working exactly as today.

## Non-goals

- Async generators (`async function*`) and `for await`: since implemented on
  D0 (frames plus an async-generator request queue, and a for-await desugar).
- Changing how ordinary (non-async) functions execute.

## Options

| Option | What it is | Ordering | Allocs/await | Effort |
|---|---|---|---|---|
| A | Status quo: promise-chain CPS desugar | Approximate at boundaries | Arrow + promise + reaction | done |
| B | CPS trampoline: keep segments, drive continuations in the VM instead of JS promises | Better, still boundary-sensitive | Continuation closures | Medium |
| C | Native async frames: reuse the generator frame, drive it from the promise queue | Exact by construction | One reaction | Large |
| D | Hybrid: native frames for D0, keep the desugar for T0/D1 | Exact on D0, unchanged elsewhere | One reaction on D0 | Large |

## Chosen: C (delivered as D, because the front end is shared)

The best-performance, best-correctness design is C. The VM already has the
hard part: a resumable frame.

`GenState` saves `pc`, the operand stack, locals, the handler stack, mapped
args and the call arguments; `Yield` suspends and `GenIncoming::{Next, Return,
Throw}` resumes. `try/catch/finally`, labeled jumps and loops are ordinary
bytecode control flow inside a frame, so they stay native - no desugar, no
flags, no completion cells.

An async function is a frame driven by a promise:

- **Call**: create the result promise `P`, create a frame, and run it
  synchronously until the first suspension (the JS-visible sync prefix).
- **Await**: lower the operand, then suspend. Let `Q = PromiseResolve(v)`
  (spec await: one call, thenable assimilation through the ordinary
  `NewPromiseResolveThenableJob`). Register one reaction on `Q`:
  - fulfilled -> enqueue `Job::AsyncResume { frame, value }`
  - rejected -> enqueue `Job::AsyncResume { frame, throw: reason }`
- **Resume**: restore the frame; on the fulfilled path push the value; on the
  rejected path raise it at the await site, so the native handler stack
  unwinds to the user's `catch`/`finally` exactly as in Node.
- **Completion**: frame returns `v` -> ResolvePromise(`P`, `v`) (assimilating);
  frame throws `e` -> RejectPromise(`P`, `e`).

This is the classic "async = generator + runner" construction, with the
runner implemented over the existing microtask queue instead of JS code.
Because `finally` is bytecode inside the frame, its continuation is the same
job as the following statement - the ordering gap disappears rather than
being patched.

Microtask accounting matches Node's: `await` on a native promise costs one
reaction; a plain value is wrapped by `PromiseResolve` and costs one
reaction; a thenable costs the assimilation job plus a reaction. Loops reuse
one frame and allocate one reaction per await, independent of iteration
count.

### Depth

A call still runs the callee's synchronous prefix on the Rust stack, as Node
does on its own stack. The existing depth bound stays; at the bound, defer
*starting the frame* as a microtask (the same recorded divergence the seg0
trampoline has today: side effects past the bound run after the sync caller).
This keeps `down(300)` working under `MAX_CALL_DEPTH` without a per-await
segment structure.

### Front-end split (option D)

`anagama-syntax` keeps `async_desugar` for tiers that cannot run frames. A
parse option - the same pattern as `ForOfLowering` - selects
`AsyncLowering::{Desugar, KeepAwait}`. The driver picks `KeepAwait` when the
target tier is D0 and `Desugar` otherwise; `both`-style runs parse per tier.
`anagama-lower-dyn` lowers `Expr::Await` to `ByteInst::Await` only when the
enclosing template is an async frame; otherwise the existing explicit error
stays.

### Performance

- Removes, per await: one arrow closure, one `Promise.resolve` wrapper
  promise, one `.then` derived promise, one reaction on the wrapper, and the
  completion-cell stores/guards.
- Removes per loop iteration: the recursive loop-arrow closure and its
  promise.
- Keeps: the frame (one allocation per async call), the result promise, one
  reaction per await, and the awaited promise itself.
- Expected effect: async-heavy code allocates O(calls + awaits) instead of
  O(awaits x segments) and stops paying a promise hop per control-flow
  boundary. No benchmark is claimed until measured; the existing A/A
  methodology in STATUS applies.

## Implementation status

Steps 1-4 landed: `AsyncLowering` in the front end, `async_fn` templates with
`await` lowered to a suspension, the promise driver with in-job resumes,
`Expr::Await` in the capture/free-variable walkers, and the D0 tier switched to
the frame path. The Node-compared D0 async suite passes, including the
try/finally and break interleavings that motivated the redesign. Async
generators and `for await` remain out, and the depth-bound sync-prefix
divergence is unchanged.

## Implementation plan (each step keeps the tree green)

1. VM: add `Await` bytecode, an async frame kind (reuse `GenState` plus a
   result-promise key), `Job::AsyncResume`, and the async call entry. Keep the
   desugar on, so nothing changes yet.
2. Add `AsyncLowering::KeepAwait` and a hidden D0 path (test-only flag) that
   uses it; run the existing D0 async cases against Node through the frame
   path and fix until they pass.
3. Flip D0 to `KeepAwait` by default, delete the seg0 trampoline, and keep
   the desugar for T0/D1. Record the corpus/differential gate.
4. Extend coverage: await in ternary/logical/call arguments (previously
   explicit errors), try/finally ordering cases, labeled jumps, and the
   delegation depth test.
5. Bench before/after and record honest numbers in LEDGER.

## Recorded limits

- Async generators and `for await` stay out.
- Past the depth bound, the sync-prefix divergence remains (a recorded
  trade, shared with today's trampoline).
- D1 keeps the desugar until it grows frame support of its own.
