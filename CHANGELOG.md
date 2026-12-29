# Changelog

All notable changes to Anagama are documented in this file. The project follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and uses semantic
versioning once it reaches 1.0; until then each workspace crate tracks the same
pre-1.0 version (`0.1.0`).

## [Unreleased]

Current version: driver `0.1.0` (not yet tagged). No release tag has been cut.

### Added

- CLI help and version surface: `anagama --help` / `-h`, `anagama help`,
  `anagama --version` / `-V`, and `<command> --help` now print to stdout and
  exit 0. Usage text covers every `run`, `build`, and `explain` flag.
- Shipped quickstart sample `examples/hello.ts` and an examples index
  (`examples/README.md`).
- Public crate-level documentation for the driver pipeline, the copy-and-patch
  and wasm backends, and the dynamic tiers.

### Changed

- README quickstart now points at the shipped sample and documents the `t0`,
  `d0`, `lir`, and `clif` outputs.
- README and status notes are aligned with the current repository state: 496
  npm corpus libraries (all matching Node), 883 unique claims in `LEDGER.json`,
  88 LIR opcodes, and the GC/arena prototypes are called out as not yet wired
  into the T0/D0 heaps.
- `rules/NOT-DOING.md` marks the 2026-12-11 session entries as historical and
  records the 2026-12-29 trade for the landed D0/D1 tiers and npm resolver.

### Documented

- Release process and tagging steps (below).
- Remaining production gaps are recorded in `HANDOFF.md` and `STATUS.md`;
  design notes that are not implemented state so at the top of the document.

## Release process

No release has been tagged yet (`git tag -l` is empty). To cut a release:

1. Confirm the version in every crate manifest and `Cargo.toml` is the intended
   release version.
2. Update this file: move the `Unreleased` entries under
   `## [<version>] - YYYY-MM-DD`, and add a fresh `Unreleased` section.
3. Run the gate from the repository root:

   ```bash
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo check --workspace
   cargo test --workspace --lib
   cargo test -p anagama-driver --test test262 --test differential --test corpus
   ```

4. Commit the release notes, then create and push an annotated tag:

   ```bash
   git commit -am "release: v<version>"
   git tag -a v<version> -m "anagama v<version>"
   git push origin HEAD --tags
   ```

5. The workspace crates are path-only internal crates today; publishing to
   crates.io is not configured. A release currently means the git tag and CI
   build from it.

## Known limitations

See `HANDOFF.md`, `STATUS.md`, and `rules/NOT-DOING.md`. Design documents under
`docs/` that describe future work say so at the top rather than presenting it as
implemented.
