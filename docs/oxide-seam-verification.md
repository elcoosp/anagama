# Oxide seam verification (Q1 row 3)

Date: 2026-12-11. Verified against the actual oxide repo at
`/Users/adm/Documents/Repos/oxide`: `docs/spec-v0.2-draft.md` (§V2-C01,
D26, D40) and the landed implementation `crates/compiler/src/native/mod.rs`
(plus `crates/compiler/Cargo.toml` features). The seam has landed in oxide
(C01 merged); this verifies anagama's ADR-25 assumptions against it.

## What matches (no drift)

- **String-in/string-out**: oxide's `NativeCompiler` trait takes verbatim
  source text and returns emitted module text; no AST type crosses. Our
  oxc 0.162 vs oxide's backend oxc pins (e.g. 0.117) therefore never
  collide — exactly the C02 spike rationale recorded in oxide.
- **Health probe**: `health_fixture()` compiles a tiny valid source once
  (OnceLock-cached); unhealthy backends are skipped under `Auto` and
  refused under `Native` (`CMP-NAT-001`). Our adapter satisfies this
  honestly: the fib fixture compiles through the real pipeline to JS.
- **CAS dimension**: oxide folds `native:{id}@{version}` into the artifact
  key (D40) so switching backends never reuses stale artifacts.

## Drift findings (numbered for follow-up)

- **D-1 Framework spellings**: oxide frameworks are `react|vue|svelte|solid`
  (`Framework::as_str`). There is no server/native spelling. ARCHITECTURE
  ADR-25 assumed a `anagama` backend selected by `auto/native/node`; the real
  selection key is `framework.compilerBackend` (Auto/Native/Node) per
  (framework, ext). anagama must register via `NativeRegistry::register`
  (the host injection seam oxide provides) with framework `"server"` —
  needs oxide-side acceptance of that spelling in `pick`.
- **D-2 CAS key shape**: ADR-25 proposed `anagama:{fn-digest}@{version}`.
  Oxide implements `native:{id}@{version}`. Function-digest keys are not
  supported; either oxide grows a digest dimension or anagama accepts the
  coarser key (whole-backend invalidation on version bump).
- **D-3 Generate targets**: oxide `Generate` is `Dom|Ssr` (UI bundles).
  anagama server handlers map at best to `Ssr`; there is no "native binary"
  generate kind. The `native-server` cargo feature ADR-25 assumed does
  not exist in oxide (features are per-UI-framework: native-vue,
  native-svelte, ...). Both need oxide-side additions; neither blocks
  anagama-side work.
- **D-4 JS emit scope**: anagama's adapter emits type-erased JS from its own
  AST for the sealed subset and *refuses* guarded boundaries (`as` casts,
  JSON schema casts) rather than dropping their guards — under oxide
  `Auto` that refusal correctly falls back to the Node pool.

## Landed on the anagama side

`anagama-driver::oxide_seam::AnagamaNativeServer` mirroring the trait shape with
anagama-owned types (no oxide dependency — the string seam is the point), a
real health probe, and Node-verified JS emit for the fixture. The
oxide-side thin adapter (`oxide-native`, per ARCHITECTURE §1.3) remains
oxide-repo work; items D-1..D-3 are its input spec.
