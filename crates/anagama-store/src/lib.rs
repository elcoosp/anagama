//! `anagama-store` v0: function-granular chained-id CAS + two-level keys with
//! early cutoff (ADR-12). On-disk layout under the store dir:
//! `objects/<aa>/<id>` content files, `manifest.json` level-1 -> id map.
//!
//! Chained id: `id = sha256(key || dep_ids... || content)` — the key covers
//! the dependency graph, so identical content under different dep graphs
//! gets different ids, and a body-only edit (same interface dep) produces
//! a new id while the level-1 manifest key stays stable for lookup.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub fn sha256_hex(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone)]
pub struct Store {
    pub dir: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    map: BTreeMap<String, String>,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(dir.join("objects")).map_err(|e| e.to_string())?;
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }
    fn manifest_path(&self) -> PathBuf {
        self.dir.join("manifest.json")
    }
    fn load_manifest(&self) -> Manifest {
        std::fs::read_to_string(self.manifest_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
    fn save_manifest(&self, m: &Manifest) -> Result<(), String> {
        let text = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
        std::fs::write(self.manifest_path(), text).map_err(|e| e.to_string())
    }
    fn object_path(&self, id: &str) -> PathBuf {
        self.dir.join("objects").join(&id[..2]).join(id)
    }
    /// Chained id for (key, deps, content).
    pub fn chained_id(key: &str, deps: &[String], content: &[u8]) -> String {
        let mut parts: Vec<&[u8]> = vec![key.as_bytes()];
        for d in deps {
            parts.push(d.as_bytes());
        }
        parts.push(content);
        sha256_hex(&parts)
    }
    /// Level-1 key: covers the key + dependency ids, NOT the content.
    pub fn level1_key(key: &str, deps: &[String]) -> String {
        let mut parts: Vec<&[u8]> = vec![key.as_bytes()];
        for d in deps {
            parts.push(d.as_bytes());
        }
        sha256_hex(&parts)
    }
    pub fn get(&self, id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.object_path(id)).ok()
    }
    pub fn put(&self, id: &str, content: &[u8]) -> Result<(), String> {
        let path = self.object_path(id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, content).map_err(|e| e.to_string())
    }
    /// Two-level get-or-compute with early cutoff:
    /// - level-1 manifest hit AND stored content hash matches `content`'s
    ///   chained id -> returns (id, true) WITHOUT needing compute (caller
    ///   passes expected chained id via `expected_id` when it already
    ///   computed content; see `get_or_compute`).
    pub fn lookup_level1(&self, key: &str, deps: &[String]) -> Option<String> {
        let m = self.load_manifest();
        m.map.get(&Self::level1_key(key, deps)).cloned()
    }
    /// Full get-or-compute: if a level-1 entry exists whose chained id
    /// matches `compute`'s would-be content hash... content is only known
    /// after compute, so the v0 contract is: compute first (cheap
    /// fingerprinting by the caller), then `get_or_compute_with` decides
    /// store-hit by chained-id equality and skips *downstream* work.
    /// Returns (id, hit).
    pub fn store_if_new(
        &self,
        key: &str,
        deps: &[String],
        content: &[u8],
    ) -> Result<(String, bool), String> {
        let id = Self::chained_id(key, deps, content);
        if self.get(&id).is_some() {
            return Ok((id, true));
        }
        self.put(&id, content)?;
        let mut m = self.load_manifest();
        m.map.insert(Self::level1_key(key, deps), id.clone());
        self.save_manifest(&m)?;
        Ok((id, false))
    }
    /// No-op rebuild fast path: returns true when a level-1 entry exists
    /// AND its stored content is byte-identical to `content` (body edits
    /// therefore miss and re-emit; interface-stable no-ops hit).
    pub fn is_noop(&self, key: &str, deps: &[String], content: &[u8]) -> bool {
        match self.lookup_level1(key, deps) {
            Some(id) => self.get(&id).as_deref() == Some(content),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("anagama-store-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn chained_ids_cover_dep_graph() {
        let a = Store::chained_id("k", &["dep1".into()], b"body");
        let b = Store::chained_id("k", &["dep2".into()], b"body");
        assert_ne!(a, b);
        let c = Store::chained_id("k", &["dep1".into()], b"body2");
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn store_hit_and_noop_semantics() {
        let dir = tmp("main");
        let s = Store::open(&dir).unwrap();
        let deps = vec!["iface-hash-1".to_string()];
        let (id1, hit1) = s.store_if_new("hello", &deps, b"v1").unwrap();
        assert!(!hit1);
        let (id2, hit2) = s.store_if_new("hello", &deps, b"v1").unwrap();
        assert!(hit2 && id1 == id2);
        assert!(s.is_noop("hello", &deps, b"v1"));
        // body edit (same interface dep): new id, not a noop
        assert!(!s.is_noop("hello", &deps, b"v2"));
        let (id3, hit3) = s.store_if_new("hello", &deps, b"v2").unwrap();
        assert!(!hit3 && id3 != id1);
        assert_eq!(s.get(&id3).unwrap(), b"v2");
        // interface change: new level-1 key entirely
        assert!(s.lookup_level1("hello", &["iface-hash-2".into()]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
