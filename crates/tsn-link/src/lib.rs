//! `tsn-link`: compiler-supplied section diff for incremental relinking
//! (ADR-12, Q1 row 2 prototype against peregrine's clone-and-patch model).
//!
//! This crate does NOT link. It computes, from two object files, which
//! sections a compiler-supplied incremental linker (peregrine Mach-O /
//! libwild ELF per ADR-12) must re-emit vs copy verbatim: per-section
//! content hash, size, relocation count. `changed_tiles` mirrors
//! peregrine's 16 KiB tile granularity for final-image diffs.

use object::{Object, ObjectSection, ObjectSymbol, ObjectSymbolTable};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SectionInfo {
    pub name: String,
    pub size: u64,
    pub hash: u64,
    pub reloc_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SectionDiff {
    pub unchanged: Vec<String>,
    pub changed: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// (section, old_reloc_count, new_reloc_count) for changed/added sections.
    pub reloc_deltas: Vec<(String, usize, usize)>,
    pub symbols_added: Vec<String>,
    pub symbols_removed: Vec<String>,
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn sections_of(bytes: &[u8]) -> Result<BTreeMap<String, SectionInfo>, String> {
    let file = object::File::parse(bytes).map_err(|e| format!("object parse: {e}"))?;
    let mut out = BTreeMap::new();
    for sec in file.sections() {
        let name = sec.name().unwrap_or("?").to_string();
        let data = sec.data().unwrap_or(&[]);
        let reloc_count = sec.relocations().count();
        out.insert(
            name.clone(),
            SectionInfo {
                name,
                size: sec.size(),
                hash: fnv1a(data),
                reloc_count,
            },
        );
    }
    Ok(out)
}

pub fn symbols_of(bytes: &[u8]) -> Result<std::collections::BTreeSet<String>, String> {
    let file = object::File::parse(bytes).map_err(|e| format!("object parse: {e}"))?;
    let mut out = std::collections::BTreeSet::new();
    if let Some(syms) = file.symbol_table() {
        for sym in syms.symbols() {
            if let Ok(name) = sym.name()
                && !name.is_empty()
            {
                out.insert(name.to_string());
            }
        }
    }
    Ok(out)
}

/// Section-level diff between two object files (Mach-O or ELF).
pub fn section_diff(old: &[u8], new: &[u8]) -> Result<SectionDiff, String> {
    let old_secs = sections_of(old)?;
    let new_secs = sections_of(new)?;
    let mut diff = SectionDiff::default();
    for (name, ni) in &new_secs {
        match old_secs.get(name) {
            None => {
                diff.added.push(name.clone());
                diff.reloc_deltas.push((name.clone(), 0, ni.reloc_count));
            }
            Some(oi) if oi.hash == ni.hash && oi.size == ni.size => {
                diff.unchanged.push(name.clone())
            }
            Some(oi) => {
                diff.changed.push(name.clone());
                diff.reloc_deltas
                    .push((name.clone(), oi.reloc_count, ni.reloc_count));
            }
        }
    }
    for name in old_secs.keys() {
        if !new_secs.contains_key(name) {
            diff.removed.push(name.clone());
        }
    }
    let (os, ns) = (symbols_of(old)?, symbols_of(new)?);
    diff.symbols_added = ns.difference(&os).cloned().collect();
    diff.symbols_removed = os.difference(&ns).cloned().collect();
    Ok(diff)
}

/// Tile indices (tile-sized chunks) whose bytes differ between two images.
/// Length mismatch counts the tail tiles as changed. Mirrors peregrine's
/// 16 KiB clone-and-patch granularity (pass 16384 for production parity).
pub fn changed_tiles(a: &[u8], b: &[u8], tile: usize) -> Vec<usize> {
    assert!(tile > 0);
    let n = a.len().max(b.len());
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < n {
        let end = (i + tile).min(n);
        let (ca, cb) = (&a[i..end.min(a.len())], &b[i..end.min(b.len())]);
        if ca != cb {
            out.push(i / tile);
        }
        i += tile;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit(src: &str) -> Vec<u8> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let p = tsn_driver::compile_source(src).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "tsn-link-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.o");
        tsn_cg_clif::emit_object(&p.lir, &path).unwrap();
        std::fs::read(&path).unwrap()
    }

    #[test]
    fn diff_identical_objects_is_empty() {
        let a = emit("export function fib(n: number): number { return n; }\n");
        let d = section_diff(&a, &a).unwrap();
        assert!(
            d.changed.is_empty() && d.added.is_empty() && d.removed.is_empty(),
            "{d:?}"
        );
        assert!(!d.unchanged.is_empty());
        assert!(changed_tiles(&a, &a, 16384).is_empty());
    }

    #[test]
    fn diff_body_edit_changes_only_code_section() {
        let a = emit(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1); }\n",
        );
        let b = emit(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n",
        );
        let d = section_diff(&a, &b).unwrap();
        // Mach-O code section changes; symbol table stable (same exports).
        assert_eq!(
            d.changed.len(),
            1,
            "expected exactly one changed section, got {d:?}"
        );
        assert!(
            d.changed[0].contains("text") || d.changed[0].contains("__text"),
            "{d:?}"
        );
        assert!(
            d.symbols_added.is_empty() && d.symbols_removed.is_empty(),
            "{d:?}"
        );
        let tiles = changed_tiles(&a, &b, 16384);
        assert!(!tiles.is_empty() && tiles.len() <= 2, "tiles={tiles:?}");
    }
}
