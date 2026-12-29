# Anagama Threat Model

This document defines the security boundary for the repository's parsers, decoders, module loader, host capability layer, and CLI. It records the untrusted inputs each surface accepts, the limits that keep hostile or malformed input from becoming a crash, hang, or escape, and the residual risks that remain by design or are not yet mitigated.

Anagama is pre-1.0 and embeds an execution engine (T0 interpreter, D0 bytecode VM, D1/LIR/Cranelift tiers). The security goal is not to sandbox arbitrary native code; it is to keep parsing, decoding, compilation, and host interaction memory-safe, bounded, and confined to the configured capabilities.

## 1. Assets and security goals

| Asset | Goal |
| --- | --- |
| Process availability | Malformed or adversarial input must return an error, not panic, abort, hang, or exhaust memory/stack. |
| Host filesystem | Guest code sees only the paths allowed by the active `Host` and `CapTable`. |
| Module resolution | A package's `exports`/`imports` metadata cannot read files outside its package root. |
| Build/promotion integrity | Untrusted package metadata and declaration files cannot forge report lines or steer compilers outside the package. |
| Determinism | Security-relevant behaviour is deterministic for the same input (SimHost, bounded budgets). |

## 2. Trust boundaries and untrusted inputs

### 2.1 Source text -> `anagama-syntax`

Inputs: TypeScript/JavaScript source from files, stdin-like callers, or guest `require`/`import`. Also the nearest `package.json` `type` lookup.

Trust: untrusted bytes/strings; valid UTF-8 is required by the Rust `&str` API.

Controls:
- `source_nesting_exceeds` lexical pre-scan rejects bracket/unary/ternary/template nesting above `MAX_NESTING_DEPTH = 512` before Oxc parses. It ignores delimiters inside strings, comments, and template raw text.
- The converter also carries a depth check (`convert_stmt`/`convert_expr`) at 512, so the conversion phase returns an explicit error rather than recursing.
- The CLI runs the whole command on a 256 MiB stack thread (`anagama-driver/src/main.rs`) because Oxc may recurse before the pre-scan/converter guard; library callers are responsible for supplying an adequate stack and honouring the documented depth contract.
- Parser diagnostics are converted to error strings; malformed syntax does not panic.

### 2.2 JSON text -> JSON parser / stringifier

Surfaces:
- `anagama-interp::parse_json` / `parse_json_with_source` (T0/D0 JSON.parse)
- `anagama-interp` JSON stringify in D0 (`json_stringify_top`/`json_ser`)
- `anagama-lir::json::parse_json` (LIR reference VM / Cranelift host)
- `anagama-cg-clif` JSON escape helpers

Trust: untrusted JS string data and file/module JSON.

Controls:
- Strict RFC-8259 grammar; rejects lax numbers, trailing input, bad escapes, raw control characters, and invalid UTF-8.
- Recursion depth is capped at `MAX_JSON_DEPTH = 512` in both parser implementations; deeper input returns an error rather than overflowing the stack.
- Object keys are stored in an insertion-ordered vector plus a `HashMap` index, so parsing a wide object is linear rather than O(n²). Source-text recording for the reviver `source` property uses a separate index map.
- Stringification keeps cycle detection via an ancestor list and a 512-frame depth cap (`Maximum call stack size exceeded` on excess).
- String escaping handles lone UTF-16 surrogates through the internal JS string encoding without panics.

### 2.3 Regex pattern and subject -> regex engine

Surfaces: `anagama-interp::regex` (fast path through the `regex` crate, bounded backtracking engine for lookaround/backreferences/forced cases) and the LIR/clif regex host wrappers.

Trust: untrusted JS strings from `new RegExp` literals, `.replace`, `.match`, `test`, etc.

Controls:
- The Rust `regex` crate enforces its own compiled-size/nesting limits and runs in linear time.
- Backtracking patterns are compiled by `BtParser`, which now caps group and `v`-class nesting at `MAX_REGEX_NESTING = 256` and returns a `SyntaxError` beyond it. The duplicate-name prescan (`parse_v_alts_depth`) has the same cap.
- One match attempt is limited to `BT_STEP_BUDGET = 1_000_000` instructions. A bounded repeat is capped at `BT_MAX_REPEAT = 100_000`; larger quantifiers are either rejected by the BT parser or clamped to 50 000 on the fast path. Past the budget the attempt reports no match instead of hanging.
- Pattern translation/class rewriting is iterative; large classes are bounded by the crate limits.

### 2.4 Module specifiers and `package.json` -> `anagama-npm` and D0 loader

Surfaces:
- `anagama-npm::resolve` / `format_of_path` / `discover_types*` / `attempt_promotion`
- D0 `require`/`import` resolution in `anagama-lower-dyn`
- nearest-package lookups in `anagama-syntax` and the D0 loader

Trust: untrusted `package.json` fields (`exports`, `imports`, `main`, `types`, `typesVersions`, dependency maps), `.d.ts` files, and source paths.

Controls:
- `exports` / `imports` targets must stay inside the package: they must start with `./`, and any `..` path segment after `*` substitution is rejected (`ERR_INVALID_PACKAGE_TARGET` in D0, `InvalidConfig` in `anagama-npm`).
- Bare specifiers with `.`/`..` subpath segments (e.g. `pkg/../../outside.js`) are rejected before joining `node_modules`, so a package subpath cannot escape its directory.
- Pattern matching in `anagama-npm` and D0 checks `spec.len() >= prefix.len() + suffix.len()` before slicing the capture, so overlapping wildcard keys such as `#a*a` with specifier `#a` cannot panic.
- Declaration discovery uses `safe_join`, rejecting absolute paths and `Component::ParentDir`; `typesVersions` ranges and malformed shapes are explicit errors.
- Type-declaration parsing caps recursive type nesting at 128 and paren stripping at 512 iterations.
- `package.json` reads are limited to 8 MiB; JS/TS entry and declaration reads are limited to 32 MiB.
- Symlinks are resolved for package scope/realpath; `node_modules` boundaries stop package-type inheritance.
- Collision-free report rendering sanitizes untrusted package names/specifiers/paths.

### 2.5 Guest program -> host capabilities

Surfaces: `anagama-host::Host` implemented by `RealHost` and `SimHost`; used by T0/D0/LIR fs builtins (`readFileSync`, `stat`, `readdir`, `mkdir`, `writeFile`, `readlink`), time, randomness, printing.

Trust: guest code is untrusted; all paths, sizes, and contents come from the guest.

Controls:
- Every filesystem operation is gated by `CapTable`. Prefix matching normalizes `.`/`..` and duplicate separators lexically before checking, so `/allowed/../secret` cannot bypass an `/allowed/` prefix.
- `RealHost` additionally resolves symlinks through the nearest existing ancestor and re-checks the real path against canonicalized allowed prefixes, preventing a symlink inside an allowed directory from reaching outside it. `SimHost` re-checks the followed virtual path and enforces capabilities on `lstat` as well.
- `allow_all()` is explicit; the default capability table is denial (`CapTable::none()`).
- `RealHost::read_file` limits content to 64 MiB and `read_dir` to 100 000 entries, returning explicit errors beyond those bounds.
- SimHost provides deterministic clock/PRNG/in-memory filesystem for replay and tests.

### 2.6 CLI -> `anagama-driver`

Surfaces: `anagama run/build/explain`, flags, file paths, coverage output paths, and env `ANAGAMA_WORKSPACE_ROOT`.

Trust: command-line arguments and the source file are untrusted input; the local user chooses paths and flags.

Controls:
- Source files are read through a 32 MiB cap (`MAX_SOURCE_BYTES`), failing explicitly instead of allocating unbounded memory.
- Invalid coverage formats, missing `--coverage-out` coverage mode, and D0-only flag combinations fail with usage/exit code 2.
- `build` writes only inside the user-specified output directory (`--out`); `--native` invokes `cargo`/`rustc` from `PATH`, which is trusted build tooling.
- The CLI executes on a big-stack thread with explicit D0 call-depth and step policies; memory is still bounded by the OS/process resources.

### 2.7 Compiler IR boundaries

`anagama-tir::validate` and `anagama-lir::validate` validate generated modules before execution; LIR reference VM has a 4096-frame depth limit, a 200M-step default budget, and D0 has `MAX_CALL_DEPTH = 128` for library callers (`on_big_stack` raises it to 20 000 on a 256 MiB stack). Fuzz tests exercise validated TIR/LIR and numeric/JSON/guard paths.

## 3. Resource limits summary

| Surface | Limit | Where |
| --- | --- | --- |
| Source nesting | 512 | `anagama-syntax` pre-scan and converter |
| CLI source read | 32 MiB | `anagama-driver/src/main.rs` |
| JSON nesting | 512 | `anagama-interp`, `anagama-lir::json` |
| Regex BT nesting | 256 | `anagama-interp::regex` |
| Regex BT steps | 1 000 000 per attempt | `BT_STEP_BUDGET` |
| Regex repeat expansion | 100 000 (BT), 50 000 fast-path clamp | `BT_MAX_REPEAT`, `clamp_huge_quantifiers` |
| `.d.ts` type recursion | 128 | `anagama-npm::types` |
| `package.json` read | 8 MiB | `anagama-npm`, `anagama-syntax` |
| Declaration/entry read | 32 MiB | `anagama-npm` |
| Host file read | 64 MiB | `anagama-host::RealHost` |
| Host readdir | 100 000 entries | `anagama-host::RealHost` |
| D0 TLA graph walk | 512 modules | `anagama-lower-dyn` |
| D0 call depth | 128 default, 20 000 big-stack CLI | `anagama-lower-dyn` |
| LIR ref VM | 4096 depth, 200M steps default | `anagama-lir` |

## 4. Audit findings and fixes

The following real defects were found during this audit and fixed at the root, with regression tests:

1. **Host capability prefix bypass (path traversal).** `CapTable::allows` used a raw `path.starts_with(prefix)` check, so `/allowed/../etc/passwd` passed an `/allowed/` prefix, and symlinks could resolve outside an allowed prefix. Fixed with lexical normalization plus canonical/symlink re-checking in `RealHost` and `SimHost` (including `lstat`).
2. **Module target escape.** `anagama-npm` validated only the leading `./` of `exports`/`imports` targets and joined the rest, allowing `./../outside.js` to escape the package root. D0's `#imports` path also joined `./` targets without a `..` check, and both resolvers joined bare `pkg/../../...` subpaths into escaping paths. Fixed in both resolvers, including post-`*`-capture substitution and bare-subpath rejection.
3. **Wildcard pattern slice panic.** Overlapping `#imports` pattern keys (e.g. `#a*a` with `#a`) sliced `spec[prefix.len()..spec.len()-suffix.len()]` without a length check in `anagama-npm` and D0. Fixed with an explicit length guard.
4. **Quadratic JSON object parsing.** The interp parser scanned all keys for every object entry and `JsonObj::insert` did a linear search, giving O(n²) CPU on wide objects (even without reviver source tracking). Fixed with a hash index while preserving insertion order.
5. **Unbounded regex backtracking-parser recursion.** Nested lookaround/capture groups and nested `v` classes could recurse until native stack overflow. Fixed with `MAX_REGEX_NESTING = 256` in `BtParser` and the duplicate-name prescan.
6. **Unbounded declaration parser recursion and paren stripping.** Deep `.d.ts` type nesting could overflow the stack and deeply parenthesized types could take quadratic time. Fixed with depth-128 parsing and a 512-iteration paren strip bound.
7. **Unbounded file reads.** CLI source, host reads, package.json, and entry/declaration reads had no size bounds. Added explicit caps with clear errors.
8. **D0 ESM graph walk recursion.** Static dependency graph walking for TLA detection is now bounded at 512 modules, conservatively refusing `require()` beyond that width.

## 5. Adversarial regression corpus

- `crates/anagama-host/tests/security.rs`: capability normalization/traversal, symlink escape, SimHost/RealHost denial.
- `crates/anagama-npm/tests/security.rs`: exports/imports traversal, overlapping wildcard patterns, malformed package.json, legitimate relative imports.
- `crates/anagama-driver/tests/security.rs`: malformed/deep/wide JSON, ReDoS and deep regex nesting, deep/malformed syntax corpus, D0 imports escape and pattern-overlap execution, deep JSON/regex D0 programs.
- Existing structured fuzz tests in `anagama-syntax`, `anagama-interp`, `anagama-lower-dyn`, and `anagama-driver/tests/test262.rs` continue to exercise deterministic mutations and validated IR.

These tests are wired into `cargo test` and therefore run locally; there is no separate fuzz target or coverage-guided harness.

## 6. Residual risks and out-of-scope

- **Oxc parser stack use.** The CLI thread is sized for deep Oxc recursion; library callers that parse untrusted source on a small thread can still exhaust their own stack before the guard runs. The lexical pre-scan covers common deep constructs, not every parser recursion shape.
- **Non-capability D0 builtins.** The `Host` capability layer governs host calls, but D0 also exposes Node-compatible builtins that read process environment variables, OS metadata, `/dev/urandom`, or spawn tools (`uname`, `sysctl`) directly. Those are not filtered by `CapTable`; deployments exposing untrusted guests should restrict the builtin surface or run in an OS sandbox.
- **Native/compiled tiers.** Compiled T0/LIR/Cranelift/D1 code runs at native speed without a per-process step/memory budget; language-level depth limits apply only where implemented. Process-level sandboxing (rlimit/cgroup/seccomp) is the deployment boundary.
- **Relative specifiers.** Relative imports/requires (`../x`) and absolute imports are intentionally permitted by the module resolvers, matching JS semantics; they remain subject to the host capability layer when actually read. Legacy `main` fields are likewise not confined to the package root.
- **TOCTOU on host files.** Capability checks resolve/canonicalize paths before the OS call; a concurrent filesystem race could swap a path between check and use. High-assurance deployments should use an OS sandbox.
- **Deterministic mutation corpus.** Fuzzing is seeded and deterministic, not coverage-guided; new parser surfaces should add corpus entries and, where available, a cargo-fuzz target.
- **CLI build tooling.** `--native` trusts `cargo`, `rustc`, and `ANAGAMA_WORKSPACE_ROOT` from the local environment; it is a developer command, not a sandbox for untrusted build inputs.
