<div align="center">
  <img src="https://cdn.jsdelivr.net/gh/elcoosp/anagama@main/docs/logo.png" alt="Anagama Logo" width="300"/>
  <p>
    <strong>A TypeScript-native engine that seals typed code and runs npm code in AOT dynamic tiers, written in Rust.</strong><br/>
    Anagama parses TypeScript with Oxc, resolves types, and places each function on a sealed, guarded, or dynamic ladder. Sealed code lowers to a typed SSA IR and real backends; untyped code runs in dynamic tiers over the same heap, object model and GC, so crossing tiers is a representation change, not engine marshalling. The dynamic subset is validated against Node on a vendored npm corpus and a test262 skeleton.
  </p>
  <p>
    <a href="https://github.com/elcoosp/anagama/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/elcoosp/anagama/ci.yml?style=flat-square&label=build" alt="Build status"/></a>
    <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/rust-1.100.1-orange?style=flat-square" alt="Rust version"/></a>
    <a href=".github/workflows/ci.yml"><img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey?style=flat-square" alt="Platforms"/></a>
    <a href="workspace-architecture.json"><img src="https://img.shields.io/badge/crates-25-blue?style=flat-square" alt="Workspace crates"/></a>
    <a href="examples/corpus/manifest.json"><img src="https://img.shields.io/badge/corpus-490%20npm%20libs-green?style=flat-square" alt="Node-compared npm corpus"/></a>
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

Create `hello.ts` and run it - the default tier is the sealed interpreter (`t0`).

```ts
function fib(n: number): number {
  return n < 2 ? n : fib(n - 1) + fib(n - 2);
}
console.log(fib(10));
```

```bash
./target/debug/anagama run hello.ts
```

```text
55
```

The same program runs on the dynamic bytecode tier and on the Cranelift compiled tier:

```bash
./target/debug/anagama run hello.ts --tier d0
./target/debug/anagama run hello.ts --tier clif
```

Both print `55` as well.

## Features

- **Sealed by construction.** Types are contracts checked at trust boundaries; functions are placed sealed (S), guarded (G) or dynamic (D), and sealed code lowers to a typed SSA IR that carries the evidence.
- **Dynamic code is not a slow island.** The D0 bytecode tier and the D1 boxed AOT tier reuse the same LIR and backends as sealed code; S↔D crossing is box/unbox on one heap with one object model and one GC.
- **Real backends, not a mock pipeline.** Cranelift JIT and object emit, aarch64 and x86_64 copy-and-patch stencils, and a wasm emitter verified under wasmtime behind a feature flag. All 59 LIR ops are covered on every backend.
- **Node-validated dynamic subset.** 432 of 490 pristine npm libraries run with Node-matching output, 58 are pinned as honest errors, and 0 are recorded divergent runs (`examples/corpus/manifest.json`). A differential harness compares the T0 oracle, compiled tiers and Node on a generated 200-program corpus.
- **Incremental by default.** A salsa query graph with early cutoff at interface hashes keeps builds responsive as modules change.
- **Claims you can check.** Every capability claim is recorded with a source in `LEDGER.json` (882 claims, 0 duplicates); `docs/ARCHITECTURE.md` is the binding spec, `STATUS.md` the handoff log.
- **Small native output.** A native hello-world links at about 377 KB, inside the 500 KB full-runtime target.

## How it works

TypeScript source goes through Oxc syntax, a type oracle, and a seal/ladder pass that assigns S/G/D placement. Sealed and dynamic code take separate IR lowerings but share the query graph, optimizer, LIR, and backend set.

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

The dynamic tiers are themselves AOT-capable: D0 is a bytecode interpreter and D1 lowers to the same LIR and backends, so untyped npm code does not fall back to a separate slow interpreter.

## Usage

| Command | What it does |
|---|---|
| `anagama run <file.ts> [--tier t0\|lir\|clif\|d0\|d1\|patch\|both]` | Run a program on a chosen tier |
| `anagama build <file.ts> [--out dir] [--native\|--wasm]` | Emit TIR/LIR text, a real `.o`, a native binary or a validated `.wasm` |
| `anagama explain <file.ts>` | Print the claims ledger for the file: seal placement, guards, JSON rows, certificates |

```bash
# Inspect where the seal placed the code and what it claims
./target/debug/anagama explain hello.ts

# Emit a native executable and a wasm artifact
./target/debug/anagama build hello.ts --native
./target/debug/anagama build hello.ts --wasm
```

The tier ladder is `t0` (interpreter oracle) → `lir` (reference interpreter) → `clif` (Cranelift) → `patch` (copy-and-patch stencils) → `d0`/`d1` (dynamic bytecode / boxed AOT) → `wasm`/`native-link` artifacts.

## Status

> [!NOTE]
> Pre-1.0 (driver `0.1.0`), built against a pinned Rust 1.100.1 toolchain. The blocking gate (fmt, clippy `-D warnings`, `cargo check`, workspace unit tests, docs check) runs on Linux; a non-blocking matrix also tests macOS and Windows. Recorded limits - for example that `Intl` is out of scope by decision, and specific dynamic-subset edges - live in `HANDOFF.md`, `STATUS.md` and `rules/NOT-DOING.md` rather than being hidden.

Open an issue at [elcoosp/anagama/issues](https://github.com/elcoosp/anagama/issues) for questions or bugs.

## Learn more

- [Architecture specification (v8)](docs/ARCHITECTURE.md)
- [Handoff notes](HANDOFF.md)
- [Status and milestone log](STATUS.md)
- [Binding non-goals](rules/NOT-DOING.md)
- [Node-compared npm corpus](examples/corpus/)
