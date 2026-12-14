# wasm execution spike (Q2 row) — NO-GO for now, with evidence

Date: 2026-12-11. ADR-27 lists wasm32-wasi as the secondary wedge target.
Question: can we execute sealed-subset code under wasmtime today?

## Evidence

- **Compile-check matrix (done):** 15/17 workspace crates pass
  `cargo check --target wasm32-wasip1` on rustc 1.100.1. Excluded by
  design: anagama-cg-clif (JIT/mmap, native-only) and anagama-driver (depends
  on it). Everything else — parser, oracle adapters, seal, TIR, LIR,
  interpreters, D0, store, npm, repr, std, host, gc, rt, link, opt —
  typechecks for wasm32-wasip1.
- **No wasm emitter exists in our stack:**
  - `cranelift-object` 0.138.1 explicitly rejects the Wasm binary format
    (`"binary format wasm is unsupported"` in ObjectBuilder::new).
  - `cranelift-wasm` (latest 0.112.3) is a *translator from WebAssembly
    to Cranelift IR* — the wrong direction, and version-lagged.
  - There is no maintained CLIF→wasm encoder in the Cranelift project
    line we pin.
- **Viable path:** a dedicated `anagama-cg-wasm` emitter over LIR using the
  `wasm-encoder` crate (0.264, verified present), structured-control-flow
  reconstruction from block params being the main work. wasmtime 51 is
  available as the execution harness (dev-dependency, feature-gated).

## Decision

NO-GO for wasm *execution* this row; compile-check coverage above is the
delivered state. Revisit when anagama-cg-wasm is scheduled (after T0-rt
migration and gc integration): emitter for the straight-line+diamond
subset first (fib), wasmtime harness behind a `wasm-e2e` feature so the
blocking gate never pays the wasmtime build.
