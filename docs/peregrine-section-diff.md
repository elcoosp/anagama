# Peregrine section-diff API design + anagama-link prototype (Q1 row 2)

Date: 2026-12-11. ADR-12 wants the linker in-process with compiler-supplied
section diffs; peregrine (local repo, Mach-O arm64 linker) already ships
clone-and-patch incremental relinks at 16 KiB tile granularity. This row
prototypes the *compiler side* of that contract in `anagama-link`. No linker
is shipped here.

## Verified peregrine facts (local repo read, 2026-12-11)

- Crate layout: pgr-core / pgr-emit / pgr-format / pgr-verify / pgr-driver /
  pgr-daemon. Warm edit loops: "clone-and-patch relinks that rewrite only
  changed 16 KiB tiles", byte-identity-tested against the one-shot link,
  every fast path gated with silent fallback to the full link.
- Library surface includes `link_to_image` (pgr-driver) producing an
  `ImageAndPlan`, plus a resident daemon (`pgrd`) for warm sessions.
- Target is Mach-O arm64 (cross-host from Linux too). ELF sibling
  (falconry/libwild per ADR-12) is not in peregrine today.

## API (landed in `anagama-link`)

- `sections_of(bytes) -> BTreeMap<String, SectionInfo{name,size,hash,reloc_count}>`
  over Mach-O and ELF objects via the `object` crate.
- `section_diff(old, new) -> SectionDiff { unchanged, changed, added,
  removed, reloc_deltas, symbols_added, symbols_removed }`.
- `changed_tiles(a, b, tile) -> Vec<usize>`: tile indices that differ,
  mirroring peregrine's 16 KiB granularity (pass 16384 in production).

## Measured on our own emitted objects (anagama-link tests)

- Identical objects: empty diff, all sections unchanged.
- One-function body edit (fib): exactly one section changed (`__text`),
  symbol set identical, <= 2 of the object's 16 KiB tiles differ.
  Caveat: today Cranelift emits one whole-module `__text` section, so the
  diff is section-coarse. Per-function sections (Cranelift
  function-sections) are the next step before tile diffs get small;
  recorded as a requirement, not claimed as done.

## Contract for the real linker integration (design, not built)

1. anagama-link supplies SectionDiff + changed_tiles; peregrine consumes them
   as the "which tiles to re-emit" plan inside its clone-and-patch path.
2. Every fast path stays gated exactly as peregrine does it: any doubt
   (unknown section kind, relocation delta mismatch) falls back to the
   full link, silently, with byte-identity vs the full link as the test.
3. ELF: same SectionDiff API over ELF objects; libwild remains the interim
   full-link fallback per ADR-12 until the falconry sibling exists.
