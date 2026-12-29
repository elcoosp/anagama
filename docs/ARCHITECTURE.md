# TS-Native Engine — Definitive Architecture v8

> **Status:** target architecture specification. Some ADRs describe roadmap work
> that is not implemented yet; the current implemented state is tracked in
> `HANDOFF.md`, `STATUS.md`, and `rules/NOT-DOING.md`.

_A self-contained consolidation of v1 (8 Nov 2026 blueprint), v2 (Perry/Forge), v3 (dispatch/claims/self-host/rooting), v4 (the frontier landscape), v5 (oxide seam), v6 (modular-first/live-patch/regions), v7 (Ibex: certificates/verified-core/cage/seam/process). Supersedes all prior versions. Every ADR is written out in full below; nothing is deferred to an earlier document. Prepared 11 Dec 2026._

_Evidence tags: **[V-code]** verified in a repository's code/internal docs at HEAD (Perry, Forge, Ibex read in prior sessions); **[V]** verified in a primary source; **[M]** memory/knowledge, not re-verified; **[E]** engineering judgment; **[A]** assumption/target, not a measured claim. All third-party numbers are self-reported, not reproduced._

---

## 0. Thesis and the four goals

**The thesis.** TypeScript types are neither hints (Perry) nor truths (unsound). They are **contracts checked at every trust boundary**. Inside a region where each entry is checked, the types are sound, and representation, dispatch, allocation, incrementality and startup can all be earned **at build time, once, with proof** — the five currencies a dynamic engine pays for at runtime.

**v8's change of emphasis.** Earlier versions bought the five currencies by _deliberately narrowing_ npm compatibility ("full dynamic npm: 40, deliberately low"). v8 rejects that trade. The four goals are now co-equal:

1. **Runtime performance** — the five currencies, SOTA on typed code.
2. **Compile time** — modular-first analysis, instant baseline tiers, a query graph with exact early cutoff.
3. **Developer experience** — live patching with heap migration, an in-editor performance lens, deterministic replay.
4. **TypeScript + npm ecosystem compatibility** — the ecosystem runs, and the seal is an _automatic promotion_, not a gate.

**The reconciliation (the v8 centerpiece).** These aren't in tension if two things hold:

- **The compatibility ladder is a performance ladder, and the runtime is unified.** Sealed (S), Guarded (G) and Dynamic (D) code share **one heap, one object model, one GC, one set of backends**. Crossing S↔D is a representation change (box/unbox), _not_ a cross-engine marshalling. So admitting untyped npm code costs the _dynamic tier's_ speed, never the sealed tier's, and never a boundary tax.
- **The dynamic tier is itself fast and AOT.** Untyped JS is not handed to a slow interpreter island; it runs in a bytecode tier (D0) that tier-ups to a boxed native AOT tier (D1) reusing the same LIR and backends. Ibex proved an agent-scale team can make untyped AOT beat Hermes 21/21 and match Node/Bun on compact kernels [V-code]. The seal then _promotes_ code D→S automatically as types and constructs allow.

**Consequence for perf-critical deploys.** Runtime size tiers (ADR-24) mean a sealed-only binary links **zero** dynamic code; a compatibility binary links D0/D1. The S-tier is never taxed by D's presence — dead-code elimination removes D when unused. You choose the envelope per deploy; the engine optimizes all four goals within it.

**What v8 deprioritizes.** Market segmentation, beachhead scoring, value curves, pricing and launch playbooks are removed. oxide remains the first consumer and the framework that constructs the seal (ADR-25), treated as an integration contract, not a go-to-market strategy. Competitors appear only as benchmark references (§9).

---

## 1. Architecture overview

### 1.1 Pipeline

```
oxide route manifest + schema contracts ─── oxide-fw-compiler (closed-world roots + guards)
   │
Oxc AST (TS and JS) ─ anagama-syntax ── interface hash from explicit export types (ADR-30)
   └─ TypeOracle v2: tsrs in-process (dev) | tsgo 7.1 API (reference) ─ anagama-types (ADR-31)
       └─ SEAL + LADDER: place each module/function on S/G/D; synthesize edge guards ─ anagama-seal (ADR-49)
           └─ lower → TIR (typed CFG SSA; TS ops; effects; ownership/local modes) ─ anagama-lower
           └─ lower → TIR-D (dynamic CFG SSA; tagged values; shape ops) ─ anagama-lower-dyn (ADR-50)
               └─ QUERY GRAPH (Salsa red-green + durability; analysis units; early cutoff at interface hashes) ─ anagama-db
                   └─ REPR stratum M (modular, every build) → stratum W (whole-program, build only)
                      + dispatch/CHA + escape/reuse + effects + certificates ─ anagama-repr (ADR-29/40)
                       └─ TIR-opt = AEGRAPH (ISLE rewrites, scoped elaboration) ─ anagama-opt
                           └─ lower → LIR (flat CFG SSA, 32-byte insts, block params) ─ anagama-lir
                               └─ LIR-opt = AEGRAPH + fastpath split + sibling tail calls + safety-check validation ─ anagama-opt
                                   └─ TIERS: T0 interp / T0.5 copy-and-patch / T1 single-pass / T2 Cranelift|Forge-IR|LLVM ─ anagama-cg-*
                                   └─ DYN TIERS: D0 bytecode interp / D1 boxed AOT (same LIR/backends) ─ anagama-cg-* (ADR-50)
                                       ├─ DEV: live patch via indirection table + heap layout migration, no link ─ anagama-dev (ADR-32)
                                       └─ BUILD: in-process object writer / libwild (ELF) / peregrine (Mach-O) ─ anagama-link
                                           └─ zero-copy image heap + AOT cache + isolate pool ─ anagama-driver
 Runtime (UNIFIED): one heap + one object model; hardened cage + EPT (ADR-42); region-per-request (ADR-34);
   sticky-Immix/Riptide GC + optional LXR RC; caged u32 refs; SoA arrays; interned strings ─ anagama-rt / anagama-gc / anagama-std
 Host: capability layer (time/random/net/fs) → thread-per-core io_uring + SIMD HTTP | deterministic simulator ─ anagama-host
 Dynamic fallback: QuickJS-ng behind DynamicRealm (conformance oracle + exotic tail) ─ anagama-dyn
 npm: resolver (exports/conditions/CJS↔ESM) + .d.ts discovery + D→S promotion ─ anagama-npm (ADR-51)
 Store: function-granular chained-id CAS + two-level keys + early cutoff + fleet profiles ─ anagama-store
 Explain/claims/lens: boundary+fallback ledger, doc-claim markers, measured-and-not-kept, LSP inlay hints ─ anagama-claims
```

### 1.2 Three modes, one IR

| Mode   | Command                                        | Analyses                   | Codegen                                                 | Linking                             | Latency target                                   |
| ------ | ---------------------------------------------- | -------------------------- | ------------------------------------------------------- | ----------------------------------- | ------------------------------------------------ |
| Dev    | `anagama dev` / `oxide dev` (resident)             | Stratum M; tsrs in-process | T0 cold, T0.5/T1 warm, Cranelift hot; D0/D1 for untyped | None: live patches                  | save → patched ≤100 ms p50                       |
| Build  | `anagama build` / `oxide build`                    | Strata M+W; PGO if profile | T2 aegraph + backend; D1 for untyped                    | object writer / libwild / peregrine | no-op ≤30 ms; 1-fn edit ≤150 ms                  |
| Deploy | `oxide deploy --target fly/lambda/fastly/bare` | as build + fleet profiles  | native AOT + image heap, or wasm32-wasi                 | release link                        | scale-to-zero init ≤5 ms native (excl. platform) |

T0 is the semantic reference for **both** the typed and dynamic worlds; every tier and backend is differential-tested against it.

### 1.3 Crate map (≤27 envelope; v8 adds two)

Every crate exposes a trait + versioned serialized schema (JSON for review, bincode for speed) so agents implement against a mock on day one. Crate policy: `workspace-architecture.json` classifies every member; the deletion test gates new crates; LOC reported live, never committed; CI rejects unclassified members and forbidden edges.

| #   | Crate                  | Contract                                                              | Category        |
| --- | ---------------------- | --------------------------------------------------------------------- | --------------- |
| 1   | anagama-syntax             | Oxc AST wrapper (TS+JS), stable node IDs, interface hashing           | compiler-core   |
| 2   | anagama-types              | `TypeOracle` (tsrs in-process / tsgo 7.1 API)                         | compiler-core   |
| 3   | anagama-seal               | ladder placement + guard synthesis + admission                        | compiler-core   |
| 4   | anagama-tir                | TIR model, validator, text, serde                                     | compiler-core   |
| 5   | anagama-lower              | `lower(TypedProgram) → tir::Module`                                   | compiler-core   |
| 6   | anagama-interp             | T0 + D0 executors (semantic oracles)                                  | compiler-core   |
| 7   | anagama-lir                | LIR model, validator, reference interp                                | compiler-core   |
| 8   | anagama-db                 | Salsa query graph + analysis units                                    | compiler-core   |
| 9   | anagama-repr               | strata M/W + escape/reuse + CHA/defun/witness + certificates          | compiler-core   |
| 10  | anagama-opt                | aegraph engine (hi + lo)                                              | compiler-core   |
| 11  | anagama-cg                 | `Backend` trait + safety-check validator                              | compiler-core   |
| 12  | anagama-cg-clif            | Cranelift (default JIT/dev)                                           | codegen-adapter |
| 13  | anagama-cg-patch           | copy-and-patch stencils + single-pass                                 | codegen-adapter |
| 14  | anagama-cg-forge           | Forge-IR (feature, release candidate)                                 | codegen-adapter |
| 15  | anagama-cg-llvm            | LLVM (feature, CI oracle)                                             | codegen-adapter |
| 16  | anagama-link               | object writer + libwild (ELF) + peregrine (Mach-O)                    | compiler-core   |
| 17  | anagama-dev                | live patching, indirection tables, layout migration                   | product         |
| 18  | anagama-rt                 | unified object model, layouts, strings, regions, cage/EPT             | runtime-core    |
| 19  | anagama-gc                 | sticky-Immix/Riptide + LXR option + CPU-target sizing                 | runtime-core    |
| 20  | anagama-std                | builtins (hot Rust + self-hosted tail)                                | runtime-core    |
| 21  | anagama-host               | capability layer, io_uring/HTTP/WinterTC, simulator                   | runtime-core    |
| 22  | anagama-dyn                | `DynamicRealm` (QuickJS-ng oracle/exotic)                             | runtime-core    |
| 23  | anagama-store              | chained-id CAS + fleet profiles                                       | compiler-core   |
| 24  | anagama-driver             | build/run/cli (image heap, pool, tiers)                               | product         |
| 25  | anagama-claims             | ledger / explain / doc-markers / LSP lens                             | tool            |
| 26  | **anagama-lower-dyn** (v8) | `lower_dyn(JsProgram) → tir::DynModule` (tagged ABI, shape ops)       | compiler-core   |
| 27  | **anagama-npm** (v8)       | resolver, exports/conditions, CJS↔ESM, .d.ts discovery, D→S promotion | compiler-core   |

oxide-side: `oxide-fw-compiler` gains the anagama backend wiring; a thin `oxide-native` adapter owns the seam (no new engine crate).

---

## 2. The compatibility ladder (v8 centerpiece)

The ladder replaces "sealed vs island." Each module and function is placed on a rung; the rung determines representation, dispatch and allocation treatment, **not whether the code runs**.

| Rung            | What runs here                                            | Representation                                                  | Boundary cost                                         | How code arrives                    |
| --------------- | --------------------------------------------------------- | --------------------------------------------------------------- | ----------------------------------------------------- | ----------------------------------- |
| **S — Sealed**  | strict typed TS; all entries guarded; sealable constructs | unboxed i32/f64/bool/ptr; caged u32; SoA; regions; certificates | none internally                                       | written sealed, or **promoted D→S** |
| **G — Guarded** | a typed interface whose implementation is D               | caller is S; impl is D                                          | box args / guard return (one rep change, shared heap) | `.d.ts` over untyped JS             |
| **D — Dynamic** | untyped JS, full ES semantics                             | tagged 64-bit word; shape-guarded property access               | none to S/G (same heap)                               | default for untyped npm             |
| **Exotic**      | constructs D0/D1 don't yet handle; native addons          | QuickJS-ng / FFI                                                | seam primitives (ADR-43)                              | rare tail                           |

**D has two tiers (ADR-50):** D0 bytecode interpreter (full semantics, the dynamic oracle, instant start) → D1 boxed AOT (reuses LIR + backends; shape guards + optional inline caches; Hermes/Ibex-class speed). Hot untyped functions tier-up D0→D1 automatically.

**Unified runtime is the load-bearing decision.** S, G and D share one heap, one GC, one object model. A sealed object handed to dynamic code is the _same object_; dynamic access makes use of its layout descriptor with a shape guard, not a hidden-class probe, and not a copy. This is what makes broad compat cheap: the boundary is a box/unbox, not a marshalling layer across two engines. (The seam law's "never alias a moving GC heap across languages" applies to the _exotic_ QuickJS/FFI tail, which is a separate engine; there we use the four primitives.)

**Promotion is a ratchet.** `anagama-npm` attempts to compile every D module as S when (a) types are available (`.d.ts`, `@types`, or sound inference), (b) constructs are sealable, (c) the boundary is guardable. On success it promotes; on failure it stays D with a coded reason in the coverage report. The **S-fraction of the dependency graph only moves up** as the compiler improves and as packages ship types. Compatibility is therefore not a fixed trade — it's a measurable, monotone climb.

**Nothing is rejected for being dynamic.** `eval`, `with`, `Proxy`, prototype mutation, `arguments`, getters/setters — all run in D. A diagnostic appears only for an unsupported host API or a missing capability grant (ADR-44), never for "this is too dynamic."

---

## 3. The five currencies (compact spine)

| Currency       | Dynamic engines pay at runtime                   | We earn at build time                                                                                    | Exit                                                        |
| -------------- | ------------------------------------------------ | -------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------- |
| Representation | hidden classes, ICs, speculative unboxing, deopt | modular-first repr authority; caged u32; SoA; niche unions; literal-union tags; ring/−0                  | chess ≤1.0× Bun instr.; zero box/tag-test in sealed hot fns |
| Dispatch       | PICs, speculative devirt, deopt loops            | defunctionalization + CHA + inline existentials + PGO devirt                                             | method_calls ≤1.0× Bun; iface <10% vs direct                |
| Allocation     | generational GC to clean up boxing               | escape/reuse; `local`/`@zero_alloc`; region-per-request; first-class isolate heaps; sticky-Immix; LXR    | JSON RSS ≤2 MB; GC p99 <1 ms; ≥95% handlers zero GC cycles  |
| Incrementality | full recompile/relink                            | Salsa red-green + durability + analysis units; interface-hash early cutoff; live patch; chained-id store | no-op ≤30 ms; 1-fn edit ≤150 ms; save→patched ≤100 ms       |
| Startup        | parse/compile/init at load                       | zero-copy image heap; training-run AOT cache; isolate pool                                               | hello ≤1 ms; server ready ≤5 ms                             |

---

## 4. The complete ADR register (1–53)

_Status key: **Active** = in force; **Superseded** = replaced, kept for lineage; **Amended** = modified by a later ADR, text below reflects the current decision. v8 additions are 49–53._

### ADR-1 — Code generation backend. **Superseded by ADR-11.**

Original: typed SSA IR is the contract; Cranelift default JIT; LLVM optional AOT; no custom machine-code generator. Current decision lives in ADR-11 (three IR levels, aegraph, pluggable backends, three-speed codegen). The irreversible decision is the IR contract, not the backend.

### ADR-2 — Tiering. **Active; amended by ADR-11/13/32/50.**

Tiers, none speculative: **T0** TIR interpreter (spec + oracle + cold code) → **T0.5/T1** copy-and-patch + single-pass baseline → **T2** aegraph + backend (hot/AOT, PGO). **No deoptimization infrastructure**: a failed guard calls the generic path; it never tears down frames. In dev, an edited function recompiles at the tier it was running in and swaps through the indirection table (ADR-32). The dynamic world has its own parallel tiers D0/D1 (ADR-50). PGO, not speculation, is how hot code gets more compile effort.

### ADR-3 — The dynamic world. **Active; rewritten in v8; mechanism in ADR-49/50.**

The dynamic world is a **first-class tier (D) of the compatibility ladder**, not an opt-in island. Untyped JS runs in D0 (bytecode interpreter, full ES semantics, shared heap) and hot untyped code tier-ups to D1 (boxed AOT). QuickJS-ng is retained behind the `DynamicRealm` trait as a **conformance oracle and exotic fallback**, not the primary island. Constructs are placed on the ladder, not rejected for being dynamic. This deliberately reverses v1's "no custom JS engine in the critical path": to deliver both performance and npm compat, the dynamic tier must share the runtime, which means owning dynamic semantics (interpreter + AOT) reusing Oxc, LIR, the backends and the GC. Ibex demonstrated this is agent-scale feasible [V-code]. Mitigation: differential testing against QuickJS/Node + test262; the interpreter-is-spec pattern.

### ADR-4 — Generics: layout-class monomorphization. **Active.**

Instantiate generic code once per **layout class** of each type argument — {f64, i32, bool, reference, each tagged-union layout, each value-struct layout} — not per type. All reference-typed `T` share one instantiation (pointer-sized, GC-traced). Global code-size budget; dictionary-passing fallback for polymorphic recursion / high fan-out. Consume **resolved** types only; never re-evaluate type-level computation (the checker computes conditional/mapped types). Numeric generics (`Array<number>`, `Map<string,number>`) stay unboxed.

### ADR-5 — Memory management. **Superseded by ADR-8.**

Original: precise mark-region Immix, non-moving, Cranelift stack maps or shadow stack. Replaced because precise stack rooting couples every backend to the GC and produces a recurring hard-to-localize bug class (Perry's five-in-a-day rooting bugs [V-code]). Current decision in ADR-8.

### ADR-6 — Structural typing vs fixed layouts. **Active; amended by ADR-17.**

Object literals get a fixed layout at the literal site. Interface-typed values use **inline existential containers** (ADR-17): a 3-word inline buffer + metadata + witness table; small values live inline (no heap box). Witness/offset tables built per (concrete layout, interface) pair; layout specialization where the concrete type is known. Property add/delete on typed values is rejected statically or placed in D. Optional fields are explicit tagged slots. Excess properties drop from layout only when no reflective use (`Object.keys`, spread, `for…in`) reaches the value.

### ADR-7 — Single representation authority. **Active; amended by ADR-29/42.**

`anagama-repr` assigns exactly one machine representation to each value-holding node (locals, temporaries, params, returns, fields, array elements); codegen reads it and may not override. Scalar lattice `I32 ⊑ F64 ⊑ Boxed`; I32 requires an interval proof **plus int demand** (a value becomes I32 only if integral, in range, and some consumer needs an int: array index, bitwise op, `Math.imul`, int typed-array store, switch on int constants) [V-code Perry]. **Ring rule**: `+`/`−` on I32 exact in double below 2^33, wrapping when all consumers are ToInt32; `*` only when `|a·b|<2^53`. **−0 observability rule**: an interval may admit −0 only when no use observes the sign of zero. **Structural-only rule**: representation is a field of the node's facts, no side tables. Representation-typed signatures; boxed adapters only for escaping functions. Niche-packed unions (`T|undefined` → nullable pointer; `number|undefined` → reserved NaN payload; small discriminated unions → tag+payload). **v4/v7 additions:** caged u32 heap refs (4 GB isolate reservation, branchless decompress), hardened into cage+EPT by ADR-42; SoA transform for sealed object arrays; interned u32 string keys; Perceus-style reuse for map/update/spread under uniqueness proof; user-facing `local` mode + `@zero_alloc` verified by escape analysis. **Acceptance: empty boundary census in sealed hot functions** (zero box/unbox calls, zero tag tests). The authority runs as two strata M/W (ADR-29). Exit: chess ≤1.0× Bun instructions (Perry 2.5–3.4× [V-code]).

### ADR-8 — GC: Riptide-by-default, LXR-by-option. **Active; amended by ADR-34/38.**

Per-isolate **first-class heap** (mimalloc-style, destroyed wholesale at request end). **Per-type IsoSubspace** (locality + a use-after-free can't type-confuse across types). **Logical-version sticky marks** for generational behavior with **no copying nursery**. Write barrier = `cellState` (black/white) + remembered set, single-check fast path `if cellState > blackThreshold return`, **emitted in TIR** (backend-agnostic). **Conservative roots** via active safepoint + signal-for-registers; **precise heap** via per-type layout descriptors. Concurrent mark with obstruction-free double-collect. Eager page purge; deferred free + heartbeat. **Budgeted nursery cap first, evacuation last** (Perry's −65% RSS came from the cap, not copying; its copying collector is off by default due to a live UAF [V-code]). **LXR RC fast path** (temporal coarsening: coalescing + deferral; 2-bit stuck counts; SATB tracing backup reusing the RC root set + decbuf) for request isolates, via MMTk Q4 spike. **No stack maps/statepoints/shadow stacks** → every backend GC-compatible by construction. Precise-debug cross-check arm measures false retention (conservative Immix/RC reported within 2–3% of exact collectors; <0.01% falsely retained [V]). Heap sized to a GC-CPU target (ADR-38); regions per request (ADR-34). Exit: GC p99 <1 ms (<1 GB heap).

### ADR-9 — Schema-specialized I/O. **Active; amended by ADR-36/43.**

`JSON.parse` into sealed `T` = guard-fused, **schema-directed on-demand** SIMD structural scan: read only fields `T` names, skip unknown keys without materializing, write straight into `T`'s (SoA) layout; generic fallback on first mismatch. Field names matched by build-time perfect hashing; string-literal-union values decode to integer tags (ADR-36). `JSON.stringify` of sealed `T` = straight-line encoder, precomputed key bytes. **rkyv zero-copy** for `structuredClone`/`postMessage`/snapshots; **simdutf** at boundaries. In oxide, the schema layer emits these decoders at every endpoint. Governed by the seam law (ADR-43). Exit: ≥2× Bun on typed JSON at 100 and 500k records (Perry wins 100-record but loses 500k: 1,649 ms vs Bun 647 ms [V-code] — the 500k row is the one to win).

### ADR-10 — Builtins split by hotness. **Active.**

Hot, layout-dominated builtins (string ops, array methods, Map/Set, JSON) in Rust as TIR intrinsics so the optimizer can inline, specialize by element representation, and fuse. Long-tail (`Intl`, `Date` formatting, rare methods) **self-hosted in sealed TS compiled by the engine** (Torque model). ICU4X data gating (~7 MB locale data linked only when named [V-code]). Strings: dual Latin-1/UTF-16 flat storage, ropes, inline short, interned keys, literal regexes compiled at build time. The same builtins serve S and D (D calls them through the tagged ABI).

### ADR-11 — Three IR levels + aegraph + three-speed codegen. **Active; amended by ADR-39.**

**TIR** carries TS semantics (layout-addressed field access, witness calls, union match, string intrinsics, guards, allocation, async state machines); the semantic optimizer lives _above_ the backend. **LIR** is Forge-shaped: fixed-size 32-byte instructions, flat `Vec` storage with `u32` handles, variable operands in one shared pool, block parameters instead of phis, on-the-fly SSA construction, verifier, text format, reference interpreter; typed Rust builders, no stringly values. **TIR-opt and LIR-opt are aegraphs**: lift pure ops into a hash-consed sea, keep the side-effect skeleton in the CFG, rewrite pure nodes with ISLE rules fused into canonicalization, scoped-elaborate back via domtree-preorder with scoped overlays. GVN/DCE/LICM/rematerialization fall out of the translation; single-pass acyclic (defs-before-uses, never updated after creation); cost-based extraction for ambiguous rewrites. **Lowering rules are declarative + verified** (Arrival/Crocus/Alive2-style). Tiers: T0 interp → T0.5/T1 copy-and-patch stencils + Winch-style single-pass (instant load compile) → T2 aegraph + Cranelift/Forge-IR/LLVM. **Forge-IR is the leading release candidate** on compile speed and parity run time (its own ten-program table gives geomean ~1.07× LLVM, wins on allocation-heavy code [V-code]; the "9/13 kernels beat LLVM" claim was not found [U]). Every pass near-linear + deterministic (exact skip-if-unchanged). Backends implement `trait Backend { fn compile(&LirFunction) -> CompiledFunction }`. In-house backend permitted only if Cranelift and Forge-IR both miss targets by >20% attributable to codegen. Exit: release compile CPU ≥4× faster than LLVM; load-time compile µs-scale/function.

### ADR-12 — Query graph + function-granular store + compiler-integrated linker. **Active; amended by ADR-30/32.**

Compiler is a **Salsa red-green query graph** with **durability** (stdlib HIGH / user LOW) over **Zig-style analysis units** (struct layout / decl type / const value / function body) keyed by per-declaration source hashes; function bodies are leaves (nothing depends on a body); backdating + early cutoff. Store = function-granular **chained-id CAS** (`id = hash(key‖content)`, so keys cover the whole dep graph and linked binaries/snapshots are storable) + **two-level keys + early cutoff** (hobereau). Key includes callee **signature** digests, not bodies, so a body edit invalidates only that function and its inline sites. Linker = **in-process, compiler-supplied section diff**, MappedFile node tree + exponential growth + reverse relocation index + O(1) flush. **This is peregrine's roadmap** (Mach-O incremental relink GA + clone-and-patch tile emit shipped [M]) **+ the falconry ELF sibling**; libwild is the interim full-link ELF fallback (Wild has _not_ shipped incremental linking as of 0.11 [V], so the reverse-reloc-index design is ours). The dev loop never links (ADR-32); linking is a `anagama build` optimization. Early cutoff keys on interface hashes (ADR-30). Fleet profiles live in the store. Exit: no-op ≤30 ms (Forge 34 ms [V-code]); 1-fn edit ≤150 ms; 2nd checkout ≤0.2 s (Forge 0.17 s [V-code]).

### ADR-13 — Zero-copy image heap + training-run cache + isolate pool. **Active.**

Build-time module init runs in T0 → **rkyv-style zero-copy archive** in rodata (mmap, relative pointers, `check`-validated, **no relocation**). Startup = "map the snapshot, run main." `anagama run --profile` training run → **AOT code+heap cache** (Leyden model; Kafka 690→285 ms [V]). Edge = **pre-warmed isolate pool** (Wasmtime). Initializers touching I/O/time/randomness detected and deferred. Module-level S/G/D flags = Leyden's dynamism middle ground. The image heap is also the dev fallback: when live patching can't apply (impure initializer change), `anagama dev` restarts from it in milliseconds and replays the in-flight request. Exit: hello ≤1 ms; Fastify-class server ready ≤5 ms.

### ADR-14 — PGO + fleet profiles. **Active.**

T0/T1 are profile producers; `anagama build --pgo` consumes a profile to drive inlining, block layout, cold outlining, fastpath splitting, guarded witness devirtualization. **Fleet-sourced PGO** (edge collects → AOT consumes) is a product feature; static rare-path heat (Forge) for T1. No deopt. Profile versioned in the store; stale-profile tolerance + static-heat fallback.

### ADR-15 — Concurrency by isolates. **Active.**

One heap per isolate; isolates on real OS threads; messages copied via ADR-9/43 encoders; deeply-readonly values (proven immutable after construction) shared by reference without copying. Compiler rejects shared mutable state. Keeps GC single-threaded per heap (the main reason ADR-8 stays simple). `worker_threads` maps to isolates.

### ADR-16 — Complexity budgets. **Active; expressed as trades per ADR-46.**

Ratcheting LOC budgets per crate; increase needs an ADR. **Crate count ≤27** (§1.3); a 28th deletes one. Initial budgets: TIR+LIR ≤40k, anagama-repr ≤30k, optimizer ≤80k, GC ≤25k, runtime core ≤120k, anagama-dev ≤15k, anagama-lower-dyn ≤35k, anagama-npm ≤20k. The budget keeps the seal honest: if facts code grows toward Perry's ~296k lines / runtime >1M [V-code], the seal is leaking.

### ADR-17 — Dispatch. **Active.**

Sealed **defunctionalization** (closures → known targets → direct calls; MLton) + **CHA** + **inline existential containers** (Swift: 3-word buffer + witness, no heap box for small values) + layout-class mono + **PGO guarded devirt**. Defun/CHA run in stratum W (build only); in dev, calls go through stratum-M existentials + the dev indirection table (the price of live patching). Exit: method_calls ≤1.0× Bun (Perry 4.4×: 35 ms vs 8 ms [V-code]); iface <10% vs direct.

### ADR-18 — Claims ledger, enforced. **Active.**

Every doc number carries a marker naming its source (code constant / test / benchmark artifact); CI re-derives, fails on drift (Perry gc-fact/gc-symbol). Benchmark tables generated from artifacts **including losses**; a **measured-and-not-kept ledger** records rejected optimizations so no agent session retries them. `anagama explain` emits the native boundary/fallback ledger bound to the binary by `text_sha256`, cache-bypassed when enabled, with a **byte-identity gate** (explain-off ≡ normal). Feeds the editor lens (ADR-33) and a per-PR cost diff. This is the public trust artifact.

### ADR-19 — Self-hosting gate. **Active.**

Self-hosted builtins compiled **by the engine** must pass the same parity suite as their Rust counterparts (three-way differential). Extend at Q12: a Fastify-class server + the chess suite compile/run identically through T0/T1/T2. Forge's Stage-2 self-hosting caught bugs nothing else caught [V-code].

### ADR-20 — Rooting-safe emitter API. **Active.**

TIR/LIR builder values carry their kind in the Rust type: `Managed<'e>` (non-`Clone`, borrows the emitter) vs `Plain` (freely cloneable scalars). Collecting emissions take `&mut self`, ending outstanding borrows. **No interior mutability in the emitter context** (Perry's borrow form couldn't run because `FnCtx` had it [V-code]). No stringly SSA. Combined with ADR-8, the rooting bug class has nowhere to live.

### ADR-21 — Strings/regex/collections. **Active.**

Interned u32 keys → pointer/u32-hash SwissTable (hashbrown) + foldhash for non-DoS paths; ropes + **sliced strings** (O(1) slice) + inline short; **string-builder TIR pass** (Turboshaft) fusing `s += x` loops; literal regexes → build-time **lazy DFA** (regex-automata) + Teddy/memchr prefilter, backtracking engine for backrefs; **array-method fusion** (Futhark/short-cut) via iterator monomorphization + inlining; inline-capacity small-object optimization.

### ADR-22 — Post-link + fleet PGO. **Active.**

T2 AOT: BOLT/Propeller Ext-TSP layout, hot/cold splitting, **text hugepages**, basic-block sections for incremental relayout. MLGO tracked, not v1.

### ADR-23 — Correctness stack. **Active; amended by ADR-39/41.**

T0 is the spec; every pass **translation-validated** (flambda2 validator / Alive2); ISLE rules verified (Arrival/Crocus); unsafe confined to `anagama-gc`/`anagama-rt`, **Kani/Verus-proven + genMC/loom-model-checked + Miri/ASan-clean**; grammar-aware fuzzing + auto-minimize; **zeal GC-stress modes**; precise-debug arm. Differential oracle T0↔T1↔T2↔Node (outputs + exit + error types). v6/v7 additions: stratum M-only vs M+W differential; live-patch differential (patched ≡ fresh on replayed request); region verifier with poisoned freed regions; simulation seeds in CI; the verified-core ledger (ADR-41) and backend check-validation (ADR-39).

### ADR-24 — Runtime size tiers. **Active.**

Selectable runtime: **stub** (bump, never frees — short-lived isolates), **minimal** (TLSF + externally-invoked GC), **full** (sticky-Immix/Riptide). **Sealed-only builds link zero dynamic code** (D0/D1 eliminated when unused); compat builds link D. **RTTI class-id table** drives `instanceof`/layout; `@unmanaged` types for FFI (no header, no GC). Exit: hello-no-runtime ≤50 KB; hello-full-runtime ≤500 KB (Perry 34 KB / ~5.5 MB [V-code]).

### ADR-25 — oxide integration seam. **Active.**

The engine ships as oxide's native server runtime via the existing **`NativeCompiler` seam** (string-in/string-out) and **`NativeRegistry auto/native/node`**: add a `anagama` backend; `auto` selects anagama for sealed-eligible server modules, the Node worker or D-tier otherwise. **D40 CAS extension:** `native:{id}@{version}` → `anagama:{fn-digest}@{compiler-version}`, two-level rollup + early cutoff. **Route manifest = closed-world root set; schema layer = guards + ADR-9 decoders** — the framework constructs the seal. **Feature gating:** add `--features native-server` (anagama) and `--features island` (D-tier); both V8-free → the full server path links in the agent sandbox (~2 cores/4 GB/8 GB), removing the CI-paste bottleneck; `jshost` (V8) becomes optional dev-compat. SSR/UI: ligature View IR + `Host` trait is the client; anagama compiles server handlers; the `Host` boundary is the FFI contract. `oxide dev` hosts the resident `anagama dev` process + LSP lens; route/component files reach the checker through TypeScript 7.1 content mappers; request boundaries open/close ADR-34 regions.

### ADR-26 — Admission ladder & strict profile. **Active; amended by ADR-30/35/49.**

User-facing contract, now aligned with the compatibility ladder: **strict** (sealable: no eval/with/Proxy-on-typed/prototype-mutation in S; `any` only at annotated boundaries; `noUncheckedIndexedAccess`-style indexing; explicit export types) → **guarded** (types trusted after synthesized guards) → **dynamic** (untyped JS in D) → **exotic/diagnostic** (unsupported host API or missing grant). Framework-generated code is strict by default; user code gets a codemod (`oxide seal --fix`). `anagama explain`/`oxide coverage` shows per-route rung + refused proof + boundary census + the S/G/D fraction. Strict _semantics_ (ADR-35) is a separate orthogonal opt-in. Capability grants (ADR-44) are a rung modifier, not a rejection.

### ADR-27 — Deployment targets & host contract. **Active; amended by ADR-37.**

`oxide deploy --target fly|lambda|fastly|bare`: **native AOT binary + image heap** → Fly Machines, Lambda custom runtime, Knative scale-to-zero, bare metal; **wasm32-wasi module with linear-memory GC** (AssemblyScript model: own GC in linear memory, no wasm-gc dependency) → Fastly Compute, secondary wasm wedge onto CF Workers. **Caged u32 refs are native on wasm32** — the layout decision pays off twice. Host contract: WinterTC/Node-subset APIs (ADR-52); thread-per-core io_uring on native; completion-based where available. All host effects go through the capability layer, so every target can run under the deterministic simulator (ADR-37). Per-platform init targets honest about platform overhead.

### ADR-28 — Agent execution model & delivery. **Active; amended by ADR-46.**

Roadmap-scale milestones (a crate seam or vertical slice per session, not knob loops); bounded recon with this document committed in-repo; machine-readable status ratchet (milestone front matter + handoff log + `workspace-architecture.json` + claims ledger); ratcheting two-way parity snapshots; pinned Node oracle; knob kill-policy; four-ways-a-gate-cannot-fail checklist; per-crate LOC budgets; measured-and-not-kept ledger. Sandbox fit: V8-free, Cranelift default, LLVM off in sandbox; `cargo check/fmt` + V8-free tests locally; CI full matrix; user pastes CI errors. The aegraph's declarative ISLE rules + verified lowering are the agent-friendly optimizer surface. Full process machinery in ADR-46.

### ADR-29 — Modular-first representation (strata M/W). **Active; amends ADR-7.**

The authority stays single but runs in two strata with a one-way rule. **Stratum M (modular, every build):** a function's ABI is a pure function of its declared, sealed signature — `number` is F64 unless branded, class types are pointers, `T|undefined` nullable, literal unions small integer tags (ADR-36), interfaces existential containers. Locals use intraprocedural intervals + int demand. Because the ABI depends only on the signature, it is part of the module's interface hash (ADR-30): **a body edit can never invalidate another module's compiled code.** **Stratum W (whole-program, build only):** cross-function int demand, CHA, defunctionalization, SoA conversion, field reordering. W may narrow internal representations and emit internal clones (e.g. `f$i32`) for closed-world call sites, but **never changes an ABI that M exposes**; exported entries keep the M signature and forward to clones. W runs incrementally on bottom-up call-graph SCC summaries with early cutoff on summary hashes. **Why this beats Perry:** Perry must solve representation globally because it doesn't trust annotations [V-code]; sealed types give most representation locally, so the global stratum is an optimization, not a correctness requirement. **Explicit numeric brands** (`import type { i32, u32, f32, i64 } from "anagama:types"`) declare branded numbers whose range/integrality are guarded at trust boundaries; arithmetic keeps JS semantics; the brand lets M pick an integer ABI without a whole-program proof. Gate: dev (M only) within 2× of release (M+W) on typed kernels; M-only vs M+W differential identical.

### ADR-30 — Explicit types at module edges. **Active.**

Sealed modules declare explicit types on every export (`isolatedDeclarations` style); a quick fix inserts them; framework-generated code satisfies the rule by construction. Each module's interface hash is computed **syntactically** from its declaration surface, without running the checker. Effects: the query graph knows exactly which dependents to re-check; checking parallelizes per module against declaration stubs; stratum-M ABIs derive from the same hash input, so early cutoff is exact. Guarded and Dynamic modules exempt.

### ADR-31 — TypeOracle v2. **Active.**

One `TypeOracle` trait, two adapters, one resolved-type schema that never leaks checker internals. **Dev oracle: tsrs, in-process** (Rust port of the TS checker, incubated in Oxc, targeting TypeScript 7.1, Node + wasm builds; experimental, vendor benchmarks [V]) — no IPC, shared memory with the query graph. **Reference oracle: tsgo through the TypeScript 7.1 API** (7.0 shipped without an API; 7.1 RC 4 Dec 2026 ships sync/async clients with program + type-checker APIs [V]). CI runs both over the corpus; any disagreement on a resolved type in a sealed node fails the build, tsgo wins. **Content mappers** (new in 7.1) present oxide route/component files as virtual TypeScript with mappings back, so diagnostics land on the lines the user wrote. Fallback: if tsrs stalls/drifts, dev runs a resident tsgo server (same semantics, slower keystrokes).

### ADR-32 — Live development: patch, never link. **Active; amends ADR-2/12.**

`anagama dev` keeps the query graph, JIT tiers and running application in one resident process. **Indirection:** dev builds call every function through a per-function slot in an indirection table (one extra load per call; release calls directly) — Subsecond's jump-table model [V]. **Patch:** an edit recompiles only affected functions (T1, or Cranelift if hot), writes to executable memory, swaps slots at a global safepoint (between requests or loop back-edge polls); frames running old code finish on it; old code reclaimed by epoch once unreferenced. **Layout migration:** a class-shape change yields a migration plan matched by field name+type — compatible fields copy, removed fields drop, new fields take their initializer if side-effect-free else mark the object stale (dev-only diagnostic on access, then the framework re-runs the request). Objects that must grow move behind a forwarding stub read through a dev-only read barrier; conservatively pinned objects stay in place behind the same stub. (Subsecond can't hot-reload struct layouts [V]; we can because the GC owns every layout descriptor.) **Module state:** top-level state survives patches; a changed pure initializer re-runs for that module only; otherwise restart from the image heap (ADR-13) and replay the in-flight request from the recorder (ADR-37). Release linking only in `anagama build`.

### ADR-33 — Performance lens. **Active.**

The resident dev process serves the editor over LSP from the same query graph. Inlay hints mark boxed values, allocations with size, dynamic dispatch with target count, guards, island/ladder crossings, `@zero_alloc`/`local` violations (errors with quick fixes: add an explicit type, replace `as` with a schema guard, mark a value `local`). CI posts an explain-ledger diff per PR listing new allocations/boxing in hot functions. Agents read the same JSON.

### ADR-34 — Region-per-request memory. **Active; amends ADR-8.**

The framework marks request entry/exit; the runtime opens a bump region per request on isolate heap pages. Sites proven non-escaping → region; proven escaping (module state, caches, timers) → GC heap; unknown → region. The ADR-8 TIR write barrier is extended: storing a region pointer into any object outside the region **evacuates the reachable region subgraph** into the GC heap (copy + forwarding). At response end the region is freed in O(1). Safe because the only references into it come from the GC heap (caught by the barrier), the stack (handler returned), or pending promises/timers (GC-heap objects, also caught). Exotic/FFI boundaries copy. Prior art: Erlang per-process heaps, ML Kit region inference [M]. Verifier mode poisons freed regions, runs under GC stress in CI. Exit: ≥95% of handler invocations finish with zero GC cycles; per-request allocation is a pointer bump.

### ADR-35 — Opt-in semantic strengthening. **Active.**

Following Hermes (range-checks typed indexing and throws [V]), a module can opt into `anagama.semantics: strict`: out-of-bounds reads throw `RangeError`, array holes rejected, deleting the `undefined` slow paths. Default stays exact JavaScript. The parity suite carries an explicit divergence list for strict modules; `anagama explain --what-if strict` reports which slow paths the switch removes.

### ADR-36 — Type-driven layouts. **Active.**

Use the information TS types carry that dynamic engines must rediscover:

| TS construct                           | Lowering                                                                                                                                        |
| -------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| String-literal union (`'GET'\|'POST'`) | u8/u16 tag; integer compares; JSON decode by build-time perfect hash; stringify by table lookup; strings materialize only at `any`/D boundaries |
| Discriminated union                    | tag read once → jump table; variant payloads niche-packed                                                                                       |
| `as const` / deep `readonly` literals  | read-only data, shared across isolates + image heap, zero copy                                                                                  |
| Object types used by schema decoders   | build-time perfect hash of field names (ADR-9)                                                                                                  |
| Template literal types                 | precompiled formatters                                                                                                                          |
| `enum` / `const enum`                  | plain integers                                                                                                                                  |

### ADR-37 — Deterministic simulation testing. **Active.**

The host exposes time, randomness, timers, network, fs only through a capability layer. Production binds it to io_uring; `anagama test --sim` binds it to a seeded single-threaded scheduler with fault injection (latency, drops, partial writes, clock skew), so any failing seed replays exactly. Production can record request inputs + nondeterministic results (behind a privacy gate) and replay them in `anagama dev`. Prior art: FoundationDB simulation, TigerBeetle VOPR [M].

### ADR-38 — Heap sizing by GC CPU target. **Active; amends ADR-8.**

Each isolate's heap grows/shrinks to hold measured GC CPU near a target (5% default), as MMTk-Ruby adopted May 2026 [V]. Memory across many isolates balanced with a MemBalancer-style square-root rule [M]. Edge deployments add a hard per-isolate cap matching the platform limit.

### ADR-39 — Backend distrust. **Active; amends ADR-11/23.**

Cranelift/Wasmtime had a critical cross-architecture advisory and an ARM64-only advisory Oct 2026, after an ARM64 sandbox escape fixed April [V]. A backend miscompile can silently drop a bounds/tag check. Therefore: every safety check required by TIR carries an identity through lowering; a validator confirms after LIR optimization that each check still dominates its access; release builds run a sampled machine-code check in CI; differential fuzzing compares every backend against T0; backend versions pinned, their advisories release blockers. Containment backstop: the hardened cage + EPT (ADR-42).

### ADR-40 — Codegen-enforced certificates (proof-carrying specialization). **Active.**

`@zero_alloc` and `local` are _requests codegen must discharge_, not author assertions. Per sealed function, codegen emits a certificate sidecar bound to the function digest claiming any of: `no-alloc`, `bounds-eliminated`, `no-indirect-call`, `disjoint-buffers`, `no-vm-boundary` (no ladder crossing), `no-gc-safepoint`. A verifier checks the claim against emitted LIR/machine code; an undischarged request is a **diagnostic with a quick fix**, never a silent fallback. This is Ibex's panel correction — they replaced tautological certificate checks with codegen-enforced ones [V-code 0020]. Certificates feed the claims ledger (ADR-18) and lens (ADR-33). Exit: every `@zero_alloc` handler carries a discharged `no-alloc` certificate; CI rejects any hot sealed function with an unproven boxing/dispatch claim.

### ADR-41 — Verified-core ledger. **Active.**

Adopt Ibex's pattern: **the proofs compile the actual production `.rs` files**, not a model. Ibex's `value_proofs.rs` directly compiles `value_core.rs` (Value/SmallValue/HeapPtr32 tag disjointness + 29-bit Smi bijection); `ept_proofs.rs` compiles `ept_core.rs` (generation checks) — 285 Verus obligations, 0 errors, zero `sorry`/`assume`/`admit`/hollow axioms, static zero-cheat audit; plus Lean4 42 theorems, Z3 13 checks, CBMC 11 harnesses [V-code TCB/0028]. anagama's verified tier: **value-tag bijection, EPT generation checks, region-barrier escape rule (ADR-34), repr-lattice soundness (ADR-29), safety-check dominance (ADR-39)**. Ship `TCB.md` + `VERIFICATION.json` + offline `verify-proofs.sh`/`verify-cbmc.sh` in CI with `--check-ledger`. **AOT and every backend stay outside the verified boundary**, covered by differential parity + UBSan + `GC_STRESS`. Rule: no claim beyond the verified tier without first landing the proof and updating the ledger. Lean4+Aristotle optional for the semantic core; performance slightly outweighs verifiability — proofs stay off the hot path and _justify_ fast unsafe paths [V-code 0000].

### ADR-42 — Hardened cage + External Pointer Table. **Active; amends ADR-7.**

Upgrade caged-u32 to Ibex's **T1b**: reserve a **4 GiB guest cage + 40 GiB `PROT_NONE` guard (44 GiB VA, fail-closed on non-64-bit/non-Unix)**; **no raw native `data_ptr` lives in a guest cell** — every host pointer goes through a kernel-owned **External Pointer Table** with **generation-checked GC handles** + **GC-invalidated borrowed arena slots**; clamp external-string/TypedArray accesses against EPT lengths; bounds-check cage-indexed host tables (`funcs`, `shapes`, `atoms`, `mod_strings`, `externals`, `CapTable`). Mobile/edge profile keeps the EPT without the VA reservation. Even a backend miscompile that forges a pointer can't escape the cage, because guest cells hold no raw pointers [V-code TCB]. The EPT is Verus-verified (ADR-41).

### ADR-43 — The seam law + four primitives. **Active.**

Unify ADR-9 messages, SoA, FFI and cross-isolate sharing under Ibex's law: **"data a language does not read costs it nothing,"** governed by one rule — **"never alias a moving GC heap across languages; share only pinned immutable refcounted memory or single-writer ping-pong arenas outside every runtime's GC, and let each language project lazy views over the same physical bytes"** [V-code 0007]. Four primitives: **SharedBytes** (pinned immutable refcounted blobs), **TypedSlab** (IBSL-style row layout; `SlabView<T>`/`BytesView` lazy views), **FrameBuffer** (single-writer ping-pong arena, turn-level handoff for 60–120 Hz numeric/SoA streams), **OpaqueHandle** (EPT-backed, ADR-42). Opt-in `SharedArrayBuffer`/`Atomics` per-realm behind a Cargo feature gate. **Within the unified S/G/D runtime this law is trivially satisfied (one GC); it governs the exotic QuickJS/FFI tail and cross-isolate/cross-language edges.**

### ADR-44 — Capability security at the host-call boundary. **Active.**

Per-module/package capability grants, agent-authored; authority is an **unforgeable host object/closure handed to a module and checked once at the Rust host-call boundary** — never ambient on `globalThis`, no per-opcode security checks, no stack walking [V-code 0000]. The `CapTable` is cage-bounds-checked (ADR-42). For npm this is a product feature: untyped D-tier packages run with explicit grants, so a compromised dependency can't read env vars and exfiltrate. Maps onto the capability layer (ADR-37) and the admission ladder (ADR-26).

### ADR-45 — Agent-VM primitives. **Active.**

Deterministic **fuel** (not wall-clock timeouts), **heap checkpoints & rollback**, **microsecond realm reset**, one-shot **structured JSON** diagnostics, exact `.ts` stack traces, hard memory caps [V-code Ibex README/0014]. For oxide: per-request fuel + realm reset _is_ the isolate-pool economics (ADR-13); checkpoints power dev replay (ADR-32/37). Makes the engine agent-friendly for server isolates, where reset-between-requests is the whole game.

### ADR-46 — The execution process. **Active; amends ADR-28.**

Adopt Ibex's machinery [V-code RULES/NOT-DOING/panel/orchestrate]:

- **Budgets are trades, not limits.** 5 blocking checks / 60 s total (a 6th deletes one in the same PR); 15 docs in `llp/current/`, 10 in `llp/foundation/` (a 16th archives one); RULES ≤700 words; skills ≤1100; source files ≤1500 lines (generated exempt, _built not committed_). "A limit gets exceptions; a trade forces someone to name what matters less."
- **Loop shape.** Every check reports _all_ failures in one run (fail-fast banned). Nothing blocks >60 s; slow verification async per-commit, attributed to the breaking commit. **Fix loops get 3 rounds**, then escalate or descope — never "iterate until green."
- **Scope.** `NOT-DOING.md` binding; moving something onto the doing-list means writing why and taking something off, as a **dated trade**. Delete, don't deprecate (no compat shims pre-1.0). Nothing generated at runtime that could be built ahead. **A spec needs an implementer and a date, or it isn't written. Only implemented specs bind.**
- **Agents remove apparatus freely and add none.** An agent PR adding a check/script/registry/config/doc needs explicit human approval.
- **Direction → panel; code → blind families.** A 5-seat weighted blind panel (Neon>Fable>Astra>Opus>Grok), mutually blind, one pass (two max), foundational/directional issues only. Code review to blind distinct families on the same diff; cross-family agreement is signal, a single-family finding is a hypothesis. Scope reviewer prompts: one reviewer, no spawning/clones/remote commands.
- **Orchestrate fleet discipline.** Probe load before dispatching (online ≠ idle ≠ qualified); a specific box per lane; warm pre-provisioned worktrees, never fresh clones; record every PID, kill only those; every wait harness-tracked; chunk small for xhigh; a 20-minute _judgment_ tick, not polling.
- **Time budgets tracked every commit; a regression is a named P0.** Defaults: one-line incremental rebuild 15 s; test-what-changed 30 s; blocking gate 60 s; full warm build 5 min; product row vs reference ≤1.0×.

### ADR-47 — Interpreter microarch + selective TigerStyle. **Active.**

T0/D0 adopt Ibex's _measured_ lessons [V-code 0030/0028]: NaN-ingress hardening that is **CBMC-proved** (the panel rejected unchecked NaN-canonicalization elimination 5/5 for tag-forgery/determinism); superinstructions (e.g. `IncDec`); narrow de-aliasing. **Every change A/B tested against an explicit A/A noise floor** (Ibex measured +0.39%/+0.27%/−0.12%/−1.10% across suites) and **withdrawn with receipts** if it doesn't beat noise. Ibex's withdrawn list is our don't-retry ledger: `preserve_none`+`musttail`, VmState packing, quickening/PIC-sentinel, `ETAG_I32`, narrow AOT unboxed chains. **TigerStyle applied selectively** — paired compile-time/runtime invariants, explicit bounds, zero mid-critical-section allocator churn, illegal states unrepresentable — _not_ a blanket rewrite or Zig port (panel 5/5 rejected). Safety > Performance > DX, but zero hot-path cost.

### ADR-48 — Dual-emit parity + blind benchmark authoring. **Active.**

One TypedIR → native **and plain JS**; bytecode target = plain-JS→compile, so two targets are **bit-identical by construction** (zero fourth backend) [V-code 0020]. For anagama: T0 is the spec; add a **plain-JS emit** so sealed modules run on Node/Bun for differential parity _and_ as a no-engine fallback deploy (browser/edge without the runtime). Benchmark arms **authored blind by frontier models in strict directory isolation (0 transcript leaks)**, cross-verified for bit-exact parity [V-code go-vs-ibx] — how you publish a ledger nobody can accuse of tuning.

### ADR-49 — Unified runtime + compatibility ladder (v8). **Active; amends ADR-3/26.**

**One heap, one object model, one GC, one set of backends for S, G and D code.** The ladder (§2) places every module/function on S/G/D/exotic; the rung determines representation/dispatch/allocation, not whether code runs. S↔D crossing is a **representation change** (box/unbox), not cross-engine marshalling: a sealed object passed to D is the same object, accessed through its layout descriptor with a shape guard. The exotic QuickJS/FFI tail is a separate engine and uses the seam primitives (ADR-43). **Promotion D→S is a monotone ratchet** driven by `anagama-npm` (ADR-51): types available + constructs sealable + boundary guardable → recompile as S; the S-fraction of the dep graph only climbs. **Perf isolation:** sealed-only builds link zero D code (ADR-24); the S-tier is never taxed by D's presence. This is the decision that lets performance and npm compat coexist: admitting untyped code costs the D-tier's speed, never the S-tier's, and never a boundary tax. Exit: top-1000 npm run with matching output; S-fraction ≥60% of sealable code by Q12, ≥80% by Q16; S-tier benchmarks unchanged whether or not D is linked.

### ADR-50 — Dynamic tiers D0/D1 (v8). **Active; mechanism for ADR-3/49.**

The dynamic world has two tiers sharing the unified runtime: **D0** — a bytecode interpreter over TIR-D (tagged 64-bit values, shape ops), full ES2024 semantics, the dynamic semantic oracle, instant start, OTA-shippable; **D1** — AOT to native with a **boxed ABI**, reusing LIR + the same backends (Cranelift/Forge-IR/LLVM), shape-guarded property access + optional inline caches, Hermes/Ibex-class speed [V-code: Ibex untyped AOT beats Hermes 21/21, 0.25× geomean]. Hot untyped functions tier-up D0→D1 automatically (fuel/counters, ADR-45). D0 is built first (compat breadth + oracle); D1 follows (perf). Both reuse Oxc parsing, the GC, the object model, the certificate/verification machinery. QuickJS-ng remains the conformance oracle for D0/D1 and the exotic fallback. **No JIT** in D1 (AOT keeps iOS-legal, startup-fast, binary-small); a baseline JIT seam is left open at zero cost today (Ibex's discipline). Exit: D1 untyped kernels within 1.5× of Bun on compact compute; D0↔D1↔QuickJS↔Node differential parity on the dynamic corpus.

### ADR-51 — npm resolution, interop, and D→S promotion (v8). **Active.**

`anagama-npm` is a first-class crate: full `package.json` `exports`/`imports`/conditional exports, `node_modules` resolution, symlinks/monorepos/workspaces, CJS↔ESM interop (default/named/`__esModule`/live-binding semantics), `.d.ts` discovery incl. `@types` and `typesVersions`. **Promotion pipeline:** for each D module, attempt S compilation using available types (`.d.ts`, `@types`, or sound inference for the `.js` fringe — Ductape-style, selectively, not as a foundation [V]); on success promote and record; on failure stay D with a coded reason. The coverage report shows the S/G/D/exotic fraction per package and per route, and the promotion delta per build. Native addons (N-API) are explicitly out of scope pre-1.0 (exotic/FFI via seam); pure-JS packages with `.d.ts` are the primary promotion target. Exit: top-1000 by dependents classified; ≥90% run (S/G/D) with matching output by Q12; resolver passes the Node ESM/CJS resolution test suite.

### ADR-52 — Node/WinterTC API surface as a first-class goal (v8). **Active; amends ADR-27.**

Compatibility is not just language semantics; it's the host API. Ship a published, versioned subset: `fs`/`fs.promises`, `path`, `buffer`, `stream` (incl. Web Streams), `http`/`https` (server + client), `crypto` (subtle + node), `fetch`/`URL`/`URLSearchParams`, `events`, `util`, `os`, `process`, `timers`, `net`/`tls` (client), `worker_threads` (→ isolates), `AsyncLocalStorage`. Built on the capability layer (ADR-37/44) so every API is simulatable and grant-gated. `node:` specifiers resolved; `Buffer` is a TypedArray view over the unified heap (zero-copy to S). A compat matrix is published per release; the suite is a blocking gate. Exit: ≥95% of a defined Node/WinterTC compat suite by Q13 (pulled forward from v1's Q13-as-afterthought to a co-equal goal); top-1000 packages' API usage covered or explicitly listed.

### ADR-53 — Compatibility scoreboard + dynamic differential oracle (v8). **Active.**

Compat is measured like performance, with the same claims-ledger discipline (ADR-18). Three numbers reported per release: **test262** (native-applicable subset, D-tier, combined); **top-1000 npm** (fraction running S/G/D/exotic with matching output, and the S-fraction of sealable code); **Node/WinterTC suite** pass rate. The dynamic differential oracle runs every D program through D0↔D1↔QuickJS-ng↔Node (outputs + exit + error types match); grammar-aware JS generators + auto-minimize feed the regression corpus. test262 combined target ≥98% (native engines struggle on test262 because it exercises dynamism [V]; the D-tier is what closes that gap, not the S-tier). Losses published; the S-fraction ratchet only moves up.

---

## 5. Performance scoreboard

Measure instructions retired + cycles from performance counters; wall time secondary; **liveness assertion on every row** (Perry's clock incident: a regenerated report read 0.0 ms everywhere [V-code]). Targets [E]; references self-reported.

| Metric                           | Reference (Dec 2026)                                           | Target                                            | ADR         |
| -------------------------------- | -------------------------------------------------------------- | ------------------------------------------------- | ----------- |
| Method dispatch                  | Perry 35 ms vs Bun 8 ms = 4.4× [V-code]                        | ≤1.0× Bun instr.                                  | 17          |
| Object-heavy typed (chess)       | Perry 2.5–3.4× Bun AOT instr. [V-code]                         | ≤1.0× Bun + empty census                          | 7/11/29     |
| Typed numeric kernels            | Perry ≈ Rust [V-code]                                          | within 10% of Rust                                | 7/11        |
| binary_trees                     | Perry 13 ms vs Bun 6 ms [V-code]                               | ≤1.2× Bun                                         | 8/34        |
| Typed JSON round trip (~1 MB)    | Perry 144 ms, Bun 219 ms [V-code]                              | ≥2× faster than Bun                               | 9/36        |
| JSON 500k records                | Perry 1,649 ms; Node 1,010; Bun 647 [V-code]                   | ≥2× faster than Bun                               | 9           |
| Peak RSS, JSON                   | Perry 3.5 MB, Rust 1.2 MB [V-code]                             | ≤2 MB                                             | 7/34/42     |
| GC pause p99 (<1 GB)             | LXR 6× throughput, 30× lower p99.9 vs Shenandoah on Lucene [V] | <1 ms                                             | 8/34/38     |
| Handlers with zero GC cycles     | —                                                              | ≥95%                                              | 34          |
| Zero-alloc handlers              | OxCaml `@zero_alloc` [M]; Ibex certificates [V-code]           | verified, codegen-discharged                      | 7/40        |
| Hello AOT start                  | Forge-built rustc 10 ms [V-code]                               | ≤1 ms                                             | 13          |
| Hello binary (no rt / full rt)   | Perry 34 KB / ~5.5 MB [V-code]                                 | ≤50 KB / ≤500 KB                                  | 24          |
| D1 untyped compact kernels       | Ibex untyped AOT 0.25× Hermes geomean [V-code]                 | within 1.5× Bun                                   | 50          |
| Release compile CPU vs LLVM      | Forge ~5× faster codegen [V-code]                              | ≥4×                                               | 11          |
| Load-time compile / fn           | Winch/copy-and-patch [M]                                       | µs-scale                                          | 11          |
| Miscompilation                   | Arrival/Crocus/Alive2 [M]; Cranelift 2026 advisories [V]       | 0 (verified rules + TV + check validation + cage) | 23/39/41/42 |
| S-tier perf with D linked vs not | —                                                              | identical (D eliminated when unused)              | 24/49       |

## 6. Compile-time & DX scoreboard

Measured on a 100k-line sealed reference app on 8 cores, from Q6. Bars: Zig incremental single-digit-ms no-op updates; Subsecond ThinLink <500 ms incremental Rust builds [V].

| Action / stage                               | Target                                                                                            | ADR         |
| -------------------------------------------- | ------------------------------------------------------------------------------------------------- | ----------- |
| Keystroke → type diagnostics                 | 30 ms p50 / 80 ms p95                                                                             | 31          |
| Keystroke → performance lens update          | 100 ms p50 / 250 ms p95                                                                           | 29/33       |
| Save → live process patched                  | 100 ms p50 / 250 ms p95                                                                           | 32          |
| Save with class-shape change → heap migrated | 250 ms p50 / 600 ms p95                                                                           | 32          |
| Re-run affected simulation tests             | 200 ms p50                                                                                        | 37          |
| `anagama dev` cold start (warm store / empty)    | 300 ms / 3 s                                                                                      | 12/13       |
| No-op rebuild                                | ≤30 ms (Forge 34 ms [V-code])                                                                     | 12          |
| One-function edit → runnable binary          | ≤150 ms                                                                                           | 12/30       |
| Second checkout                              | ≤0.2 s (Forge 0.17 s [V-code])                                                                    | 12          |
| Cold release build (100k LOC)                | ≤10 s: parse ≤0.3, check ≤2.5, seal+lower ≤0.8, M ≤0.3, W ≤1.0, opt ≤2.0, codegen ≤2.0, link ≤0.5 | 11/29/30/31 |
| Dev build vs release on typed kernels        | ≤2× slower                                                                                        | 29          |
| npm install → first run (top-100 pkg)        | ≤5 s warm store                                                                                   | 12/51       |

**DX surface:** live patch + layout migration (32); in-editor performance lens with quick fixes (33); `anagama explain`/`oxide coverage` showing rung + refused proof + boundary census + S/G/D fraction (18/26/49); deterministic replay of any failing seed or recorded request (37); agent-VM fuel/checkpoints/realm-reset (45); the RULES/panel/orchestrate process (46). The inner loop never links; the lens shows the cost of every line as it is written.

## 7. Compatibility scoreboard (v8)

| Metric                                            | Target                                        | ADR   |
| ------------------------------------------------- | --------------------------------------------- | ----- |
| test262 combined (S-applicable + D)               | ≥98%                                          | 50/53 |
| test262 D-tier alone                              | ≥95%                                          | 50    |
| top-1000 npm running (S/G/D) with matching output | ≥90% by Q12, ≥95% by Q16                      | 49/51 |
| S-fraction of _sealable_ top-1000 code            | ≥60% by Q12, ≥80% by Q16                      | 49/51 |
| Node/WinterTC compat suite                        | ≥95% by Q13                                   | 52    |
| Node ESM/CJS resolution suite                     | 100%                                          | 51    |
| D0↔D1↔QuickJS↔Node differential parity            | 100% on dynamic corpus                        | 53    |
| Packages needing exotic fallback                  | ≤5% (eval-heavy/native-addon tail), published | 49/51 |
| Native addons (N-API)                             | out of scope pre-1.0; FFI via seam            | 51    |

Honesty: the S-tier alone will not pass test262 (it exercises dynamism [V]); the **D-tier is what delivers compat**, and the unified runtime is what keeps it from taxing the S-tier. The S-fraction is a ratchet, not a fixed trade.

---

## 8. Roadmap (16 quarters, four-goal-anchored)

**P0 — Foundations + the 90-day wedge (Q1–Q2).**
Q1: Oxc + TypeOracle go/no-go (tsrs in-process vs tsgo 7.1 API); interface hashing; TIR v0; seal prototype; stratum-M spike; aegraph spike on `cranelift-egraph`; copy-and-patch stencil prototype; dispatch microbench; Forge-IR adaptability spike; peregrine section-diff API design; oxide seam spec; **RULES/NOT-DOING/LLP skeleton + panel/orchestrate skills + TCB/VERIFICATION skeleton**; **the public wedge = schema-directed JSON decode into a sealed layout with a discharged `no-alloc` certificate + a Verus-proved value-tag core + a blind-authored benchmark**.
Q2: TIR + LIR interpreters beside each other; **D0 bytecode interpreter skeleton (dynamic oracle)**; Salsa query graph + analysis units, early cutoff at interface hashes; claims-marker CI; differential harness vs tsc+Node; test262 skeleton; **anagama-npm resolver v0 (exports/conditions/CJS↔ESM)**.
Exit: oracle covers 100% of nodes in a 500-file corpus; ≥98% match on a 2,000-program core corpus; one currency proven publicly; resolver passes Node resolution suite.

**P1 — Backend & runtime + oxide v0 (Q3–Q6).**
Q3: T0.5 copy-and-patch + T1 single-pass; rooting-safe emitter; dev indirection tables + first live function patch.
Q4: GC — MMTk spike (StickyImmix vs LXR) + mimalloc-style isolate heaps + capped nursery; precise-debug arm; Kani/Verus on unsafe core; region-per-request prototype + poisoning verifier; heap sizing by GC CPU target; **hardened cage + EPT**.
Q5: repr strata M/W (caged u32 + SoA + reuse + local/zero_alloc + type-driven layouts); first `anagama explain` + lens v0; strings/arrays/collections; **certificates emitted by codegen**; **D1 boxed AOT v0 (untyped numeric/control subset)**.
Q6: async/modules; zero-copy image heap + isolate pool; startup ≤2 ms gate; layout migration; **oxide integration v0: one sealed route type runs native in oxide dev, sandbox-buildable, with live patching**; **D0 full ES semantics + QuickJS conformance oracle wired**.
Exit: 50 real single-file TS programs identical to Node; hello RSS <15 MB; oxide sealed route native end-to-end; §6 inner-loop targets met; D0 passes ≥90% test262.

**P2 — Compatibility frontier + design partners (Q5–Q8, overlapping).**
Q7: guards + ladder placement; marshalling; oxide coverage UX; schema-layer integration; capability host + deterministic simulator; **capsec grants**.
Q8: **anagama-npm promotion pipeline (D→S) + .d.ts/@types discovery**; top-1000 classified; schema-directed JSON + rkyv messages; **D1 hot tier-up**; 5–10 design partners on a real oxide edge app.
Exit: guard overhead <5% on hot pathways; ≥90% of top-1000 run (S/G/D) with matching output; S-fraction ≥60% of sealable code; three currencies on a real app vs Bun.

**P3 — Performance (Q7–Q12).**
Q9: three-way backend bake-off (Cranelift/Forge-IR/LLVM) behind the aegraph; safety-check validator gates every backend.
Q10: PGO + BOLT-style layout + fastpath split + sibling tail calls + string-builder pass; stratum W complete with SCC summaries.
Q11: LLVM AOT only if Q9 gap >25% (feature-flagged).
Q12: builtins split + self-host gate + runtime size tiers; oxide deploy adapters (Fly/Lambda/Fastly-wasm); **S-fraction ≥60% confirmed; D1 within 1.5× Bun on compact untyped kernels**.
Exit: five currencies on the corpus; public ledger v1 with losses.

**P4 — Production hardening (Q11–Q16).**
Q13: **Node/WinterTC subset ≥95% (ADR-52, co-equal goal)**; compat matrix published.
Q14: fuzzing/security — structure-aware fuzz of TIR + TIR-D + guards, sanitizer matrices, external audit of unsafe; 0 open memory-safety issues; 30 days fuzz-clean; backend advisory process.
Q15: tooling — DWARF/source maps debugger, profiler, coverage UX, docs; production recorder + replay into `anagama dev`.
Q16: **v1.0 = oxide-native server/edge engine + standalone `anagama` CLI**; published compatibility matrix + support policy; **top-1000 ≥95% running, S-fraction ≥80% of sealable code, test262 combined ≥98%**.

---

## 9. Technical watch (benchmark references only)

| System               | What it proves                                                                                                                                                                   | Reference numbers (self-reported)                                                                                                                                      |
| -------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ibex** (expo/ibex) | strict subset → native is shipping; untyped AOT beats Hermes; unified-runtime + certificates + verified core + cage/EPT + seam + capsec + agent process are agent-scale feasible | untyped AOT 0.25× Hermes geomean, 21/21; `.ibx.ts` <100 KiB/<1.5 ms; Verus 285 obligations; server/edge throughput **sworn off pre-1.0** in binding NOT-DOING [V-code] |
| **Perry**            | typed AOT beats Node/Bun on small kernels; boxed-by-default ABI is the gap                                                                                                       | chess 2.5–3.4× Bun instr.; method_calls 4.4×; JSON 500k 1,649 ms vs Bun 647; hello 34 KB / 5.5 MB [V-code]                                                             |
| **Forge**            | a small Rust IR+backend reaches LLVM parity at 3–5× less compile CPU; CAS store makes rebuilds near-no-ops                                                                       | codegen ~5× faster than LLVM; ten-program geomean ~1.07× LLVM; no-op 34 ms; 2nd worktree 0.17 s [V-code]                                                               |
| **Bun**              | the dynamic-speed bar to beat on HTTP/JSON                                                                                                                                       | Rust runtime layer since 1.4, still JSC [V]                                                                                                                            |
| **Node/V8**          | the compat bar; the default                                                                                                                                                      | universal npm; slowest cold start/memory [A]                                                                                                                           |

Ibex is the quality bar and a potential interop partner (oxide can route embedded/agent targets to Ibex, server/edge to anagama; the seam law is the contract). It is not a server/edge competitor before 1.0 by its own binding non-goals.

---

## 10. Execution model & CI

- **Roadmap-scale milestones per session** (a crate seam or vertical slice), not knob loops. Bounded recon; this document committed in-repo.
- **Machine-readable status ratchet:** milestone front matter + handoff log + `workspace-architecture.json` + claims ledger + `VERIFICATION.json`. No rebuilt PR-body scoreboards.
- **Gate machinery (Perry/Forge/Ibex):** ratcheting baselines that only move down; two-way parity snapshots (new failure red, listed failure that starts passing also red; crashes never accepted); pinned Node oracle; four-ways-a-gate-cannot-fail checklist; knob kill-policy; per-crate LOC budgets; measured-and-not-kept ledger; A/A noise floor before landing any perf change; budgets-as-trades; report-all-failures; 3-round fix loops; agents-add-no-apparatus; only-implemented-specs-bind.
- **Differential everything:** T0 is the typed spec, D0 the dynamic spec; every pass translation-validated; every backend compared to T0; D0↔D1↔QuickJS↔Node; grammar-aware generators + auto-minimize; the aegraph's declarative ISLE rules + verified lowering are the agent-friendly optimizer surface.
- **Sandbox fit:** V8-free engine; Cranelift default; LLVM + Verus/CBMC off in the 4 GB sandbox (run in CI); `cargo check/fmt` + V8-free tests locally; CI full matrix; user pastes CI errors. The unified D-tier is V8-free, so the full compat path also links locally.
- **Direction → 5-seat blind panel; code → blind multi-family review; orchestrate fleet discipline** (probe load, specific box per lane, warm worktrees, PID tracking, harness-tracked waits, 20-min judgment tick, chunk small for xhigh).

---

## 11. Risks

| Risk                                                     | Early warning                            | Contingency                                                                                                                     |
| -------------------------------------------------------- | ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| **Owning dynamic semantics is too big** (ADR-3 reversal) | D0 test262 <90% by Q6; D0↔QuickJS drift  | Keep QuickJS-ng as the primary D engine longer; D1 only for the hot fraction; unified heap via seam instead of full unification |
| **Unified object model complicates the S-tier**          | S-tier benchmarks regress when D linked  | ADR-24 size tiers eliminate D when unused; keep S object layouts independent of D shape system                                  |
| **D→S promotion stalls on real npm**                     | S-fraction <40% by Q12                   | Invest in .d.ts-driven guarding (G-tier) so callers stay S even when impl is D; sound inference selectively                     |
| **Node API surface swamps effort**                       | compat suite <90% by Q13                 | Publish a smaller explicit subset; capability-gate the rest; don't slip the five currencies                                     |
| Region barrier misses an escape                          | poisoned-read in verifier/GC-stress      | release blocker; affected sites fall back to GC heap                                                                            |
| Live patching corrupts state                             | patched-vs-fresh differential fails      | restart from image heap + request replay; patching dev-only                                                                     |
| Stratum M too slow in dev                                | dev/release gap >2×                      | run W summaries incrementally for hot modules in dev                                                                            |
| tsrs diverges/stalls                                     | CI oracle disagreements                  | tsgo-only dev oracle; slower keystrokes, same semantics                                                                         |
| Backend miscompile drops a safety check                  | validator/differential finding; advisory | pin versions; two-backend agreement for sensitive deploys; cage+EPT containment                                                 |
| Conservative roots retain too much                       | precise-debug arm >5% delta              | precise roots only in T2 AOT via LLVM statepoints                                                                               |
| Aegraph extraction cost blows up                         | TIR-opt >2× pass-pipeline time           | bound e-class size; deterministic pass pipeline for cold code                                                                   |
| MMTk integration weight                                  | Q4 spike >1 quarter                      | hand-rolled sticky-Immix behind same barrier contract                                                                           |
| Caged u32 4 GB limit                                     | large-heap server >4 GB                  | multi-cage isolates or 64-bit refs for big-heap mode                                                                            |
| Incremental release linker correctness                   | linker-diff mismatches                   | differential vs full link every PR; libwild full link on doubt                                                                  |
| Forge-IR single-maintainer risk                          | cadence stalls                           | stay on Cranelift; LIR keeps switch cheap                                                                                       |
| Snapshot semantics drift from Node init order            | module-eval parity failures              | per-module opt-out; snapshot only pure-initializer modules                                                                      |
| Fleet PGO staleness                                      | regressions after deploy                 | stale-profile tolerance + static heat fallback                                                                                  |
| Solo-dev bandwidth                                       | phase slips >2 quarters                  | portfolio reuse (peregrine/hobereau/ligature/falconry); narrow envelope; agent machinery; cancel Q11 unless data demands        |
| Complexity growth (agent)                                | crate count >27 / facts >30k LOC pre-Q8  | deletion test + budgets; seal leaking if facts grow toward Perry's size                                                         |
| Benchmarks good, real apps not                           | wins only on micro rows                  | gate on chess suite + real oxide server + top-1000 npm, not micro rows                                                          |

---

## 12. Sources & evidence

- **[V-code] Ibex** (expo/ibex at HEAD, read prior session): README; rules/RULES.md; rules/NOT-DOING.md (binding server/edge non-goals, dated trades 2026-12-06/09); TCB.md (T1b cage+EPT, Verus 285 obligations, verified-tier rule); LLP 0000 (Exact3, ≥Hermes bar, no-JIT, capsec, Lean4+Aristotle), 0020 (`.ibx.ts` TypedIR→C11/JS, codegen-enforced certificates, <100 KiB/<1.5 ms, untyped AOT beats Hermes 21/21), 0007 (seam law + SharedBytes/TypedSlab/FrameBuffer/OpaqueHandle), 0030 (interpreter microarch, A/A noise floor, land-or-withdraw), 0028 (selective TigerStyle, Verus/Lean4/Z3/CBMC counts); skills/panel, skills/orchestrate; bench/go-vs-ibx.
- **[V-code] Perry, Forge** at HEAD (10 Dec 2026): representation.md, program-facts.md, garbage-collector.md, rfc-rooting-by-construction.md, fallback-diagnostics.md, AGENTS.md, crate-policy.md, README benchmark tables; forge ARCHITECTURE/benchmarks/engineering-notes/forge-opt README/releases.
- **[V] Frontier landscape** (v4): Cranelift aegraph (cfallin Apr 2026), V8 Turboshaft/pointer-compression, Winch, copy-and-patch, JSC Riptide, LXR (PLDI'22), OxCaml, Perceus, flambda2, Zig incremental (mlugg Jul 2026), Wild, GraalVM/Leyden JEP 483, ISLE Arrival/Crocus, Salsa, mimalloc v3, sonic-rs, rkyv, AssemblyScript, MLton/Stalin.
- **[M] oxide/portfolio:** NativeCompiler seam, NativeRegistry auto/native/node, D40 CAS, V8-link sandbox constraint; peregrine (incremental relink GA, clone-and-patch tile emit), hobereau (two-level-key action graph + early cutoff), ligature (Deny/Lint/Allow, byte-identical View IR, Host trait), falconry kernel/siblings. Verify oxide against `docs/spec-v0.2-draft.md` at Q1.
- **[A]** All scoreboard targets; market/compat adoption fractions. All third-party performance numbers self-reported, not reproduced.
