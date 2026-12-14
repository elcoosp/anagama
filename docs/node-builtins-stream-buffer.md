# Node builtin shims III scoping: stream / buffer / crypto / process (2026-12-13, Batch GG)

Design-first scoping note (no code changes). Context: D0
`require()` currently resolves, in order: builtin shims
(`url` FY, `path`/`util`/`events` GA), then relative files,
then upward `node_modules` walks (GE). Every other
`node:`-prefixed or bare builtin specifier Errs with
`Error: Cannot find module '<name>'` at load time — explicit,
never silent.

## Buffer (`buffer` module + global `Buffer`)

Surface worth having (used by safe-buffer consumers, etag-adjacent
code, HTTP stacks):

- Constructors/factories: `Buffer.alloc(n)`, `Buffer.from(x[, enc])`,
  `Buffer.concat(list[, total])`, `Buffer.byteLength(s[, enc])`,
  `Buffer.isBuffer(x)`, `Buffer.isEncoding(e)`.
- Encoding conversions: utf8 (default), hex, base64, latin1,
  ascii, utf16le (subset: first four).
- Instance behaviour: numeric index access (`buf[0]`), `.length`,
  `.toString(enc[, start, end])`, `.slice(a, b)` (copy semantics
  in modern Node for Buffer.from-created buffers), `.equals(other)`,
  iteration via for-of index protocol (D0 for-of over arrays works
  today if Buffer is Arr-backed).

Representation options:
1. **Arr-backed (recommended Phase A)**: a Buffer is our existing
   `Value::Arr` of byte numbers tagged with a `__anagama_buffer` prop
   (same boxing trick as regex values, Batch FT). Index reads,
   `.length`, iteration, and `Array.isArray(buf) === false`
   divergence (Node: false; ours would read true unless Tagged
   check in Array.isArray — that check is one sentinel-arm
   change: isArray returns false for tagged buffers).
   Methods (`toString`, `slice`, `equals`, `write`?) dispatch via
   the existing sentinel/BuiltinMethod machinery. No new Value
   variant, no shape-table interaction. Cost: ~1 batch.
2. Byte-string backing (`Value::Str` of latin1 bytes): breaks
   utf8 multibyte handling and index semantics. Rejected.

Out of scope for Phase A: `buf.write`, `buf.copy`, `pool` semantics,
`Buffer.poolSize`, slow-buffer deprecations, hex/base64 in
`buf.toString` beyond the four encodings above.

## Crypto (`crypto` module) — `createHash` subset

`etag`-class consumers need `createHash('md5'|'sha1'|'sha256')`
with `update(data[, enc])` (chainable) and `digest([enc])`
(hex/base64/raw Buffer). Rust std has no hashes; in-tree
implementations of MD5 (~80 lines) and SHA-256 (~100 lines) are
well-understood and testable against Node vectors. SHA-1 similar.
Digest state must live somewhere: a boxed Obj with sentinel
methods (same pattern as events), digest computed incrementally
per update (or buffered-and-hashed at digest() — buffering is
simpler and honest for the subset; memory is process-lifetime
leak class like everything else).

Recommendation: Phase B after Buffer (etag's digest output is
often fed to Buffer/hex paths). Random bytes (`randomBytes`)
reads the host RNG — but D0 determinism tests (SimHost seeded)
would need the host trait extended; defer `randomBytes` until
a consumer requires it.

## Process global

`process.argv`/`env`/`version`/`platform` are plain data —
trivial Obj/Fn-free shims keyed off the host (RealHost: real
env/argv slice passed at VM construction; SimHost: empty).
`process.exit(code)` -> DynFlow error with code (CLI exit code
mapping exists for run failures; exit(0) must be distinguishable
from Err — needs a dedicated DynFlow::Exit variant).
`process.nextTick/setImmediate` need an event loop (below).
`process.stdout.write` needs host print plumbing (exists via
console.log capture; wire as sentinel calling host print).

## Stream (`stream` module) — the hard one

`Readable`/`Writable`/`Transform`/`PassThrough`/`pipeline` are
*async producer/consumer protocols*: `_read(size)` callbacks,
`push(chunk)` backpressure, `pipe(dest)` with pause/resume,
`'data'/'end'/'error'/'finish'` events on an event loop, plus
`for await...of` async iteration. Our DynVm is a synchronous
stack machine with no scheduler: there is no place for a
producer to be resumed. A faithful subset needs:

1. A microtask/nextTick queue in DynVm (FIFO, drained between
   top-level statements and after each host callback) — this is
   a VM-level scheduling change, not a shim.
2. Stream state machines on the listener-table machinery
   (events shim exists): `on('data')` flowing mode = push-driven
   delivery; paused mode = buffered chunks with `read()` pulls.
3. `pipe()` wiring flowing-mode data events to dest `write()`,
   respecting write() return/backpressure signals structurally
   (we can fake the signal: always return true = "accepted",
   documented divergence).

Even the subset distorts semantics (sync delivery vs Node's
async chunking). `destroy`/`unpipe`-class consumers would run
but with timing divergences that byte-parity probes can miss.

**Decision: NO-GO for stream until a scheduler design exists**
(it interacts with the D1 async model and the host capability
story). Revisit triggers: (a) a corpus target needs streams
end-to-end, (b) microtask queue lands for another reason
(Promise support in D0 is the natural trigger — promises need
the same queue).

## Sequencing

| Phase | Surface | Effort | Unlocks |
|---|---|---|---|
| A | Buffer subset (Arr-backed) + process data props | 1 batch | safe-buffer-class consumers, etag buffer paths |
| B | crypto createHash md5/sha1/sha256 (buffered digest) | 1 batch | etag flips pinned-Err -> pinned-run |
| C | stream subset on a microtask queue | design + 2–3 batches | destroy/stream consumers (deferred) |

Phase A is the next implementation row when this note is
picked up; B follows immediately after (etag corpus pin).
