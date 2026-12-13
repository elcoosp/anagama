# Stream scheduling design: microtask queue for D0 (2026-12-13, Batch GM)

Design-first note (no code changes). Trigger context:
`docs/node-builtins-stream-buffer.md` deferred `stream` until a
scheduler design exists, shared with Promise support. This note
sketches that scheduler against the *current* DynVm execution
model and records a NO-GO for implementation until a consumer
requires it.

## Current execution model (facts)

- `DynVm::exec_prepared` runs one template frame to completion
  (or throw) in a single Rust call; nested calls recurse natively
  (`call_fn_value`, CallValue arms) with `depth` accounting and a
  50M-step fuel counter per frame.
- There is no event loop, no callback deferral, and no notion of
  "return to caller then continue later": every host/library
  callback (event emitters, Array.map callbacks, require()
  module mains) executes synchronously inside the caller's Rust
  stack frame. This is why ee-first (Batch GB) works: emit()
  invokes listeners inline.
- `DynVm::call` (the public entry) runs `main` to completion;
  the CLI prints accumulated `output` afterwards. A scheduler
  must therefore drain queued work before `call` returns, or
  output after the drain point would be lost.

## Scheduler sketch (microtask queue)

Two FIFO queues on DynVm (spec-shaped):

```text
next_tick_queue   // process.nextTick callbacks (higher priority)
microtask_queue   // promise reactions, queueMicrotask
```

Drain rule (bounded approximation of Node): after the outermost
`exec_prepared` frame returns to `DynVm::call` (depth back to
base), and after each host-invoked callback completes at the top
level, loop: drain next_tick fully, then drain microtasks fully
(jobs enqueued during draining go to the same queues and are
processed in the same drain cycle, next_tick always first).
Cap total drain steps (fuel) so a self-requeueing task Errs
(`D0 microtask fuel exceeded`) instead of hanging — the CLI
big-stack thread has the same 50M-step spirit.

Enqueue surfaces:
- `queueMicrotask(fn)` global sentinel -> push (fn, []).
- `process.nextTick(fn, ...args)` sentinel -> next_tick queue.
- Promise reactions (below).

What does *not* change: synchronous code keeps exact current
semantics (byte-parity corpus unaffected), because the queues
are empty for every program that doesn't enqueue.

## Promise subset on the queue

- `Promise(executor)` sentinel ctor: executor runs synchronously
  at construction (spec) via `call_fn_value` with resolve/reject
  sentinel fns capturing a promise-state side-table entry
  (`HashMap<key, PromiseState { state, value, reactions }>`,
  keyed like emitter listeners).
- `.then(onFulfilled, onRejected)` returns a new promise;
  settling enqueues reaction jobs on the microtask queue.
- `.catch` = `.then(undefined, onRejected)`; `.finally` = wrapped
  then. `Promise.resolve/reject/all/race` statics.
- `async`/`await` syntax: converter currently Errs async
  functions. Desugaring async functions to explicit promise
  chains is a separate converter project; the scheduler does
  not need it (callbacks + .then suffice for the stream/probe
  shapes below).

## Stream subset on the scheduler

- `Readable.from(iterable/array)`: flowing-mode source that
  enqueues chunk-delivery jobs on the microtask queue
  (one chunk per job) to `data` listeners registered via the
  events shim (`on('data')` already fires synchronously —
  flowing delivery must instead be queued so `pipe()` wiring
  order matches Node closely enough for finite streams).
- `PassThrough`: writable side buffers chunks, readable side
  emits them via queued jobs; `write()` returns true always
  (backpressure signal faked — recorded divergence).
- `pipe(dest)`: `data` -> `dest.write(chunk)`; on source `end`,
  call `dest.end()`.
- Byte-parity is only claimed for *fully consumed finite*
  streams collected through a sink that records chunks; timing
  (chunk boundaries under backpressure) will diverge from Node.

## Risks / interactions

- **Reentrancy**: draining inside `call` while frames unwind
  must save/restore `active_exports` and dir_stack state per
  job (jobs are closure values with home templates — the
  exec_prepared wrapper already restores active_exports; the
  drain loop must run jobs through `call_fn_value`, which goes
  through that wrapper).
- **Fuel/depth**: jobs run at depth ~0; a job that enqueues
  itself forever must hit the fuel cap, not the call-depth cap.
- **require() during drain**: loaded-module mains execute
  synchronously inside jobs just like now (dir_stack frames
  push/pop correctly as long as jobs don't interleave mid-load;
  they can't — loads are synchronous).
- **Determinism (SimHost)**: queue order is deterministic
  (FIFO); SimHost clock/RNG only enter via host calls in jobs,
  same as today.

## Decision

**NO-GO for implementation now (2026-12-13).** Revisit triggers,
in order: (1) a corpus/benchmark target needs Promise or stream
semantics end-to-end (tiny synchronous subsets can be probed
without the queue: e.g. `Promise.resolve(1).then(...)` printing
before synchronous code would *fail* today because `.then`
callbacks would need deferral to match Node ordering — that
probe is the trigger test), or (2) async/await syntax support
is scheduled (needs the queue regardless).

When triggered, land in this order: scheduler queues + drain in
`DynVm::call` → Promise subset → `queueMicrotask`/`nextTick` →
stream subset (Readable.from/PassThrough/pipe only).
