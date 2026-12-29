<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/elcoosp/anagama@main/docs/logo.png" alt="Anagama Logo" width="300"/>
  <p>
    <strong>A TypeScript-native engine that seals typed code and runs npm code in AOT dynamic tiers, written in Rust.</strong><br/>
    Anagama parses TypeScript with Oxc, resolves types, and places each function on a sealed, guarded, or dynamic ladder. Sealed code lowers to a typed SSA IR and real backends; untyped code runs in a dynamic bytecode tier (D0) or boxed AOT tier (D1) that reuses the same LIR backends where applicable. The dynamic subset is validated against Node on a vendored npm corpus and a test262 skeleton.
  </p>
  <p>
    <a href="https://github.com/elcoosp/anagama/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/elcoosp/anagama/ci.yml?style=flat-square&label=build" alt="Build status"/></a>
    <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/rust-1.100.1-orange?style=flat-square" alt="Rust version"/></a>
    <a href=".github/workflows/ci.yml"><img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey?style=flat-square" alt="Platforms"/></a>
    <a href="workspace-architecture.json"><img src="https://img.shields.io/badge/crates-25-blue?style=flat-square" alt="Workspace crates"/></a>
    <a href="examples/corpus/manifest.json"><img src="https://img.shields.io/badge/corpus-496%20npm%20libs-green?style=flat-square" alt="Node-compared npm corpus"/></a>
    <a href="docs/ARCHITECTURE.md"><img src="https://img.shields.io/badge/docs-architecture%20v8-informational?style=flat-square" alt="Architecture docs"/></a>
  </p>
  <p>
    <a href="#quickstart">Quickstart</a> •
    <a href="#features">Features</a> •
    <a href="#how-it-works">How it works</a> •
    <a href="#usage">Usage</a> •
    <a href="#status">Status</a> •
    <a href="#learn-more">Learn more</a>
  </p>
</div>

## Quickstart

Requires the pinned Rust toolchain (`rust-toolchain.toml`, stable 1.100.1).

```bash
cargo build -p anagama-driver
```

Create `hello.ts` (or use the shipped `examples/hello.ts`) with:

```ts
function fib(n: number): number {
  return n < 2 ? n : fib(n - 1) + fib(n - 2);
}
console.log(fib(10));
```

Run it - the default tier is the sealed interpreter (`t0`).

```bash
./target/debug/anagama run examples/hello.ts
```

```text
55
```

The same program runs on the dynamic bytecode tier, the LIR reference interpreter and the Cranelift compiled tier:

```bash
./target/debug/anagama run examples/hello.ts --tier d0
./target/debug/anagama run examples/hello.ts --tier lir
./target/debug/anagama run examples/hello.ts --tier clif
```

All three print `55` as well.

## Features

- **Sealed by construction.** Types are contracts checked at trust boundaries; functions are placed sealed (S), guarded (G) or dynamic (D), and sealed code lowers to a typed SSA IR that carries the evidence.
- **A dynamic tier with an AOT path.** D0 is a stack bytecode interpreter over the dynamic module; D1 lowers untyped code to the same LIR and Cranelift backend as sealed code. The shared-heap and GC integration remains tracked as open work in `HANDOFF.md`.
- **Real backends, not a mock pipeline.** Cranelift JIT and object emit, aarch64 and x86_64 copy-and-patch stencils, and a wasm emitter exercised under wasmtime behind the `wasm-e2e` feature flag. LIR defines 88 opcodes; each backend covers its documented subset and returns an explicit unsupported-op error otherwise.
- **Node-validated dynamic subset.** All 496 pristine npm libraries in `examples/corpus/manifest.json` run with Node-matching output (0 pinned errors, 0 recorded divergences). A differential harness compares the T0 oracle, compiled tiers and Node on a generated 200-program corpus.
- **Incremental groundwork.** A salsa query graph with early cutoff at interface hashes (`anagama-db`), plus a content-addressed store that lets `anagama build` skip no-op object writes.
- **Claims you can check.** Every capability claim is recorded with a source in `LEDGER.json` (883 claims, 0 duplicate names); `docs/ARCHITECTURE.md` is the target architecture spec, and implemented state is tracked in `HANDOFF.md` and `STATUS.md`.
- **Small native output.** A native `examples/hello.ts` binary links at 377,632 bytes (~369 KiB), inside the 500 KB full-runtime target.

## How it works

TypeScript source goes through Oxc syntax, a type oracle, and a seal/ladder pass that assigns S/G/D placement. Sealed and dynamic code take separate IR lowerings; sealed code (and D1) share the LIR and backend set, and the workspace also provides the salsa query graph (`anagama-db`) and aegraph optimizer (`anagama-opt`, opt-in via `--opt`).

```mermaid
flowchart LR
  TS[TypeScript / JS source] --> SYN[anagama-syntax]
  SYN --> TY[anagama-types]
  TY --> SEAL[anagama-seal]
  SEAL -->|S / G| L[anagama-lower]
  SEAL -->|D| LD[anagama-lower-dyn]
  L --> DB[(anagama-db)]
  LD --> DB
  DB --> REPR[anagama-repr]
  REPR --> OPT[anagama-opt]
  OPT --> LIR[anagama-lir]
  LIR --> CG[anagama-cg-clif / cg-patch / cg-wasm]
  LD -->|D0 bytecode / D1 boxed AOT| LIR
```

D0 is a bytecode interpreter over the dynamic module; D1 lowers the same dynamic module to the shared LIR and backends.

## Usage

Run `anagama --help` for the full CLI reference.

| Command | What it does |
|---|---|
| `anagama run <file.ts> [--tier t0\|lir\|clif\|d0\|d1\|patch\|both] [--opt] [--coverage[=text\|json\|html]] [--coverage-out <file>] [--profile]` | Run a program on a chosen tier (default `t0`); coverage and profile are D0-only |
| `anagama build <file.ts> [--out dir] [--native\|--wasm]` | Emit TIR/LIR/explain text and a real `.o`; `--native` links a native binary and `--wasm` emits a wasm module |
| `anagama explain <file.ts>` | Print the claims ledger for the file: seal placement, guards, JSON rows, certificates |
| `anagama --help` / `anagama --version` | Print CLI help or the driver version |

```bash
# Inspect where the seal placed the code and what it claims
./target/debug/anagama explain examples/hello.ts

# Emit a native executable and a wasm artifact into ./out
./target/debug/anagama build examples/hello.ts --out out --native
./target/debug/anagama build examples/hello.ts --out out --wasm
```

The tier ladder is `t0` (interpreter oracle) → `lir` (reference interpreter) → `clif` (Cranelift) → `patch` (copy-and-patch stencils) → `d0`/`d1` (dynamic bytecode / boxed AOT) → `wasm`/`native-link` artifacts. `anagama build --native` builds a small host shim with Cargo, so the first run in a new output directory needs the Rust toolchain and registry access.

## Status

> [!NOTE]
> Pre-1.0 (driver `0.1.0`), built against a pinned Rust 1.100.1 toolchain. The blocking gate (fmt, clippy `-D warnings`, `cargo check`, workspace unit tests, docs check) runs on Linux; a non-blocking matrix also tests macOS and Windows. Recorded limits - for example that `Intl` is out of scope by decision, that the GC/arena prototypes are not yet wired into the T0/D0 heaps, and specific dynamic-subset edges - live in `HANDOFF.md`, `STATUS.md` and `rules/NOT-DOING.md` rather than being hidden. See [CHANGELOG.md](CHANGELOG.md) for the current unreleased version and release steps.

Open an issue at [elcoosp/anagama/issues](https://github.com/elcoosp/anagama/issues) for questions or bugs.

## Learn more

- [Changelog and release process](CHANGELOG.md)
- [Architecture specification (v8)](docs/ARCHITECTURE.md)
- [Handoff notes](HANDOFF.md)
- [Status and milestone log](STATUS.md)
- [Binding non-goals](rules/NOT-DOING.md)
- [Shipped examples](examples/README.md)
- [Node-compared npm corpus](examples/corpus/)
