//! `anagama-host` v0: capability layer at the host-call boundary (ADR-37/44).
//!
//! Every host effect (time, randomness, file reads, printing) goes through
//! the `Host` trait. Production binds `RealHost`; tests and deterministic
//! replay bind `SimHost` (seeded PRNG, virtual clock, in-memory FS).
//! Authority is an unforgeable host object handed to the VM once
//! (ADR-44 pattern) — never ambient global state consulted per-opcode.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

/// Metadata returned by `Host::stat` (Batch MJ, fs.stat subset).
#[derive(Debug, Clone, Copy)]
pub struct StatInfo {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub is_file: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub mtime_ms: i64,
    pub atime_ms: i64,
    pub ctime_ms: i64,
}

pub trait Host {
    fn now_ms(&mut self) -> i64;
    fn random_f64(&mut self) -> f64;
    fn read_file(&mut self, path: &str) -> Result<String, String>;
    /// Filesystem metadata (Batch MJ); hosts without stat
    /// support inherit an explicit Err.
    fn stat(&mut self, _path: &str) -> Result<StatInfo, String> {
        Err("stat unsupported by host".into())
    }
    /// Like `stat`, but does not follow a final symlink.
    fn lstat(&mut self, path: &str) -> Result<StatInfo, String> {
        self.stat(path)
    }
    /// Symlink target for `path` (realpath support, PAH54); hosts
    /// without link support inherit an explicit Err.
    fn readlink(&mut self, _path: &str) -> Result<String, String> {
        Err("readlink unsupported by host".into())
    }
    fn write_file(&mut self, _path: &str, _content: &str) -> Result<(), String> {
        Err("write_file unsupported by host".into())
    }
    fn remove_file(&mut self, _path: &str) -> Result<(), String> {
        Err("remove_file unsupported by host".into())
    }
    fn mkdir(&mut self, _path: &str, _recursive: bool) -> Result<(), String> {
        Err("mkdir unsupported by host".into())
    }
    fn remove_dir_all(&mut self, _path: &str) -> Result<(), String> {
        Err("remove_dir_all unsupported by host".into())
    }
    fn read_dir(&mut self, _path: &str) -> Result<Vec<String>, String> {
        Err("read_dir unsupported by host".into())
    }
    fn print(&mut self, text: &str);
}

#[derive(Debug, Clone)]
pub struct CapTable {
    /// Allowed read prefixes (empty = deny all reads in RealHost terms;
    /// the dev default `allow_all` is explicit, never implicit).
    pub read_prefixes: Vec<String>,
}

impl CapTable {
    pub fn allow_all() -> Self {
        Self {
            read_prefixes: vec!["/".into()],
        }
    }
    pub fn none() -> Self {
        Self {
            read_prefixes: Vec::new(),
        }
    }
    pub fn allows(&self, path: &str) -> bool {
        let path = normalize_cap_path(path);
        self.read_prefixes.iter().any(|prefix| {
            let prefix = normalize_cap_path(prefix);
            if prefix.is_empty() {
                return true;
            }
            if prefix == "/" {
                return path.starts_with('/');
            }
            path == prefix
                || path
                    .strip_prefix(&prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
    }
}

/// Lexically normalize a path for capability checks: collapse `.`/`..`
/// and duplicate separators so an allowed prefix cannot be escaped with
/// `/allowed/../secret`. Leading `..` on relative paths is preserved.
fn normalize_cap_path(path: &str) -> String {
    use std::path::Component;
    let mut absolute = false;
    let mut parts: Vec<String> = Vec::new();
    for comp in std::path::Path::new(path).components() {
        match comp {
            Component::Prefix(p) => parts.push(p.as_os_str().to_string_lossy().into_owned()),
            Component::RootDir => absolute = true,
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|last| last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..".into());
                }
            }
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Resolve symlinks in the existing prefix of `path`, appending any
/// non-existent tail lexically. Used to re-check capabilities after
/// symlink resolution so a link inside an allowed directory cannot
/// point outside it.
fn resolve_existing_ancestor(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut cur = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            let mut out = real;
            for seg in tail.iter().rev() {
                out.push(seg);
            }
            return Some(out);
        }
        tail.push(cur.file_name()?.to_os_string());
        if !cur.pop() {
            return None;
        }
    }
}

/// Maximum bytes a `RealHost` read returns in one call. Bounds
/// allocation from host-file reads; larger files fail explicitly.
pub const MAX_HOST_READ_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum directory entries returned by one `read_dir` call.
pub const MAX_HOST_READ_DIR_ENTRIES: usize = 100_000;

/// Production host: wall clock, OS randomness entropy via splitmix seeded
/// from time, real filesystem reads gated by the cap table.
pub struct RealHost {
    pub caps: CapTable,
    rng_state: u64,
}

impl RealHost {
    pub fn new(caps: CapTable) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9);
        Self {
            caps,
            rng_state: seed ^ 0x2545_F491_4F6C_DD1D,
        }
    }
    pub fn allow_all() -> Self {
        Self::new(CapTable::allow_all())
    }
    /// Capability check that also accounts for symlinks: the lexical
    /// path must be allowed and its resolved real path must also fall
    /// inside an allowed prefix (with prefixes canonicalized the same
    /// way so a symlinked allowed root still matches).
    fn allows_real(&self, path: &str) -> bool {
        if !self.caps.allows(path) {
            return false;
        }
        let Some(real) = resolve_existing_ancestor(std::path::Path::new(path)) else {
            return true;
        };
        let Some(real_str) = real.to_str() else {
            return false;
        };
        if self.caps.allows(real_str) {
            return true;
        }
        self.caps.read_prefixes.iter().any(|prefix| {
            resolve_existing_ancestor(std::path::Path::new(prefix))
                .and_then(|canon| canon.to_str().map(str::to_string))
                .is_some_and(|canon| {
                    CapTable {
                        read_prefixes: vec![canon],
                    }
                    .allows(real_str)
                })
        })
    }
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn metadata_times(md: &std::fs::Metadata) -> (i64, i64, i64) {
    let ms = |t: std::io::Result<SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    };
    (ms(md.modified()), ms(md.accessed()), ms(md.created()))
}

impl Host for RealHost {
    fn now_ms(&mut self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
    fn random_f64(&mut self) -> f64 {
        (splitmix(&mut self.rng_state) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn read_file(&mut self, path: &str) -> Result<String, String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: read {path}"));
        }
        use std::io::Read;
        let file = std::fs::File::open(path).map_err(|e| format!("read {path}: {e}"))?;
        let mut text = String::new();
        file.take(MAX_HOST_READ_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|e| format!("read {path}: {e}"))?;
        if text.len() as u64 > MAX_HOST_READ_BYTES {
            return Err(format!(
                "read {path}: file exceeds {MAX_HOST_READ_BYTES} bytes"
            ));
        }
        Ok(text)
    }
    fn readlink(&mut self, path: &str) -> Result<String, String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: readlink {path}"));
        }
        std::fs::read_link(path)
            .map(|p| p.to_string_lossy().to_string())
            .map_err(|e| format!("readlink {path}: {e}"))
    }
    fn stat(&mut self, path: &str) -> Result<StatInfo, String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: stat {path}"));
        }
        let md = std::fs::metadata(path).map_err(|e| format!("stat {path}: {e}"))?;
        Ok(real_stat_info(&md))
    }
    fn lstat(&mut self, path: &str) -> Result<StatInfo, String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: lstat {path}"));
        }
        let md = std::fs::symlink_metadata(path).map_err(|e| format!("lstat {path}: {e}"))?;
        Ok(real_stat_info(&md))
    }
    fn write_file(&mut self, path: &str, content: &str) -> Result<(), String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: write {path}"));
        }
        std::fs::write(path, content).map_err(|e| format!("write {path}: {e}"))
    }
    fn remove_file(&mut self, path: &str) -> Result<(), String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: remove {path}"));
        }
        std::fs::remove_file(path).map_err(|e| format!("remove {path}: {e}"))
    }
    fn mkdir(&mut self, path: &str, recursive: bool) -> Result<(), String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: mkdir {path}"));
        }
        let r = if recursive {
            std::fs::create_dir_all(path)
        } else {
            std::fs::create_dir(path)
        };
        r.map_err(|e| format!("mkdir {path}: {e}"))
    }
    fn remove_dir_all(&mut self, path: &str) -> Result<(), String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: remove {path}"));
        }
        std::fs::remove_dir_all(path).map_err(|e| format!("remove {path}: {e}"))
    }
    fn read_dir(&mut self, path: &str) -> Result<Vec<String>, String> {
        if !self.allows_real(path) {
            return Err(format!("capability denied: readdir {path}"));
        }
        let mut names = Vec::new();
        for ent in std::fs::read_dir(path).map_err(|e| format!("readdir {path}: {e}"))? {
            if names.len() >= MAX_HOST_READ_DIR_ENTRIES {
                return Err(format!(
                    "readdir {path}: exceeds {MAX_HOST_READ_DIR_ENTRIES} entries"
                ));
            }
            let ent = ent.map_err(|e| format!("readdir {path}: {e}"))?;
            names.push(ent.file_name().to_string_lossy().to_string());
        }
        names.sort();
        Ok(names)
    }
    fn print(&mut self, text: &str) {
        println!("{text}");
    }
}

fn real_stat_info(md: &std::fs::Metadata) -> StatInfo {
    #[cfg(unix)]
    let (mode, uid, gid) = {
        use std::os::unix::fs::MetadataExt;
        (md.mode(), md.uid(), md.gid())
    };
    #[cfg(not(unix))]
    let (mode, uid, gid) = (if md.is_dir() { 0o40755 } else { 0o100644 }, 0, 0);
    let (mtime_ms, atime_ms, ctime_ms) = metadata_times(md);
    StatInfo {
        mode,
        uid,
        gid,
        size: md.len(),
        is_file: md.is_file(),
        is_dir: md.is_dir(),
        is_symlink: md.file_type().is_symlink(),
        mtime_ms,
        atime_ms,
        ctime_ms,
    }
}

/// Deterministic simulator host (ADR-37): seeded PRNG, virtual clock that
/// advances by a fixed step per `now_ms` call, in-memory filesystem.
/// Same seed + same program = byte-identical outputs and clock readings.
pub struct SimHost {
    pub caps: CapTable,
    rng_state: u64,
    clock_ms: i64,
    pub files: BTreeMap<String, String>,
    /// Simulated symlinks: link path -> target (absolute or relative
    /// to the link's parent).
    pub links: BTreeMap<String, String>,
    pub dirs: BTreeSet<String>,
    pub out: Vec<String>,
    pub calls: Vec<String>,
}

impl SimHost {
    pub fn new(seed: u64) -> Self {
        Self {
            caps: CapTable::allow_all(),
            rng_state: seed ^ 0x2545_F491_4F6C_DD1D,
            clock_ms: 1_700_000_000_000,
            files: BTreeMap::new(),
            links: BTreeMap::new(),
            dirs: BTreeSet::new(),
            out: Vec::new(),
            calls: Vec::new(),
        }
    }
    pub fn with_file(mut self, path: &str, content: &str) -> Self {
        self.files.insert(path.to_string(), content.to_string());
        self
    }
    pub fn with_link(mut self, path: &str, target: &str) -> Self {
        self.links.insert(path.to_string(), target.to_string());
        self
    }
    pub fn deny_all(mut self) -> Self {
        self.caps = CapTable::none();
        self
    }
    /// Lexically resolve symlinks in `path` against `links` (bounded).
    fn follow_links(&self, path: &str) -> String {
        let mut out = std::path::PathBuf::new();
        let mut todo: std::collections::VecDeque<std::path::PathBuf> = std::path::Path::new(path)
            .components()
            .map(|c| std::path::PathBuf::from(c.as_os_str()))
            .collect();
        let mut hops = 0;
        while let Some(seg) = todo.pop_front() {
            let s = seg.to_string_lossy();
            match s.as_ref() {
                "/" => out.push("/"),
                "." => {}
                ".." => {
                    out.pop();
                }
                _ => {
                    out.push(&seg);
                    if hops < 40
                        && let Some(t) = self.links.get(&out.to_string_lossy().to_string())
                    {
                        hops += 1;
                        let t = std::path::PathBuf::from(t);
                        let base = out.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                        let joined = if t.is_absolute() { t } else { base.join(t) };
                        out.pop();
                        let comps: Vec<std::path::PathBuf> = joined
                            .components()
                            .map(|c| std::path::PathBuf::from(c.as_os_str()))
                            .collect();
                        for cc in comps.into_iter().rev() {
                            todo.push_front(cc);
                        }
                    }
                }
            }
        }
        out.to_string_lossy().to_string()
    }
}

impl Host for SimHost {
    fn now_ms(&mut self) -> i64 {
        self.calls.push("now_ms".into());
        let t = self.clock_ms;
        self.clock_ms += 1;
        t
    }
    fn random_f64(&mut self) -> f64 {
        self.calls.push("random".into());
        (splitmix(&mut self.rng_state) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn read_file(&mut self, path: &str) -> Result<String, String> {
        self.calls.push(format!("read_file:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: read {path}"));
        }
        let real = self.follow_links(path);
        if !self.caps.allows(&real) {
            return Err(format!("capability denied: read {path}"));
        }
        self.files
            .get(path)
            .or_else(|| self.files.get(&real))
            .cloned()
            .ok_or_else(|| format!("no such file: {path}"))
    }
    fn readlink(&mut self, path: &str) -> Result<String, String> {
        self.calls.push(format!("readlink:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: readlink {path}"));
        }
        let real = self.follow_links(path);
        if !self.caps.allows(&real) {
            return Err(format!("capability denied: readlink {path}"));
        }
        self.links
            .get(path)
            .cloned()
            .ok_or_else(|| format!("not a symlink: {path}"))
    }
    fn stat(&mut self, path: &str) -> Result<StatInfo, String> {
        self.calls.push(format!("stat:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: stat {path}"));
        }
        let real_check = self.follow_links(path);
        if !self.caps.allows(&real_check) {
            return Err(format!("capability denied: stat {path}"));
        }
        if self.dirs.contains(path) {
            return Ok(StatInfo {
                mode: 0o40755,
                uid: 0,
                gid: 0,
                size: 0,
                is_file: false,
                is_dir: true,
                is_symlink: false,
                mtime_ms: self.clock_ms,
                atime_ms: self.clock_ms,
                ctime_ms: self.clock_ms,
            });
        }
        let real = self.follow_links(path);
        match self.files.get(path).or_else(|| self.files.get(&real)) {
            Some(content) => Ok(StatInfo {
                mode: 0o100644,
                uid: 0,
                gid: 0,
                size: content.len() as u64,
                is_file: true,
                is_dir: false,
                is_symlink: false,
                mtime_ms: self.clock_ms,
                atime_ms: self.clock_ms,
                ctime_ms: self.clock_ms,
            }),
            None => Err(format!("no such file: {path}")),
        }
    }
    fn lstat(&mut self, path: &str) -> Result<StatInfo, String> {
        self.calls.push(format!("lstat:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: lstat {path}"));
        }
        if let Some(target) = self.links.get(path) {
            return Ok(StatInfo {
                mode: 0o120777,
                uid: 0,
                gid: 0,
                size: target.len() as u64,
                is_file: false,
                is_dir: false,
                is_symlink: true,
                mtime_ms: self.clock_ms,
                atime_ms: self.clock_ms,
                ctime_ms: self.clock_ms,
            });
        }
        self.stat(path)
    }
    fn write_file(&mut self, path: &str, content: &str) -> Result<(), String> {
        self.calls.push(format!("write_file:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: write {path}"));
        }
        let real = self.follow_links(path);
        if !self.caps.allows(&real) {
            return Err(format!("capability denied: write {path}"));
        }
        self.files.insert(path.to_string(), content.to_string());
        Ok(())
    }
    fn remove_file(&mut self, path: &str) -> Result<(), String> {
        self.calls.push(format!("remove_file:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: remove {path}"));
        }
        let real = self.follow_links(path);
        if !self.caps.allows(&real) {
            return Err(format!("capability denied: remove {path}"));
        }
        self.files
            .remove(path)
            .map(|_| ())
            .ok_or_else(|| format!("no such file: {path}"))
    }
    fn mkdir(&mut self, path: &str, _recursive: bool) -> Result<(), String> {
        self.calls.push(format!("mkdir:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: mkdir {path}"));
        }
        let real = self.follow_links(path);
        if !self.caps.allows(&real) {
            return Err(format!("capability denied: mkdir {path}"));
        }
        self.dirs.insert(path.to_string());
        Ok(())
    }
    fn remove_dir_all(&mut self, path: &str) -> Result<(), String> {
        self.calls.push(format!("remove_dir_all:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: remove {path}"));
        }
        let real = self.follow_links(path);
        if !self.caps.allows(&real) {
            return Err(format!("capability denied: remove {path}"));
        }
        let prefix = format!("{path}/");
        self.files
            .retain(|k, _| k != path && !k.starts_with(&prefix));
        self.dirs.retain(|d| d != path && !d.starts_with(&prefix));
        Ok(())
    }
    fn read_dir(&mut self, path: &str) -> Result<Vec<String>, String> {
        self.calls.push(format!("read_dir:{path}"));
        if !self.caps.allows(path) {
            return Err(format!("capability denied: readdir {path}"));
        }
        let real = self.follow_links(path);
        if !self.caps.allows(&real) {
            return Err(format!("capability denied: readdir {path}"));
        }
        let prefix = format!("{path}/");
        let mut names: BTreeSet<String> = BTreeSet::new();
        for k in self.files.keys().filter_map(|k| k.strip_prefix(&prefix)) {
            names.insert(k.split('/').next().unwrap_or("").to_string());
        }
        for d in self.dirs.iter().filter_map(|d| d.strip_prefix(&prefix)) {
            names.insert(d.split('/').next().unwrap_or("").to_string());
        }
        if names.is_empty() {
            return Err(format!("no such directory: {path}"));
        }
        Ok(names.into_iter().collect())
    }
    fn print(&mut self, text: &str) {
        self.out.push(text.to_string());
    }
}

/// Host-call kinds shared across tiers (TIR/LIR/D0 encodings).
pub const HOST_NOW_MS: u8 = 0;
pub const HOST_RANDOM: u8 = 1;
pub const HOST_READ_FILE: u8 = 2;

pub fn host_name(kind: u8) -> Option<&'static str> {
    Some(match kind {
        HOST_NOW_MS => "anagama_now_ms",
        HOST_RANDOM => "anagama_random_f64",
        HOST_READ_FILE => "anagama_read_file",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sim_is_deterministic() {
        let run = |seed: u64| {
            let mut h = SimHost::new(seed).with_file("/data.txt", "hello");
            let mut s = Vec::new();
            for _ in 0..3 {
                s.push(h.now_ms());
                s.push(h.random_f64().to_bits() as i64);
            }
            s.push(h.read_file("/data.txt").unwrap().len() as i64);
            s
        };
        assert_eq!(run(42), run(42));
        assert_ne!(run(42), run(43));
    }

    #[test]
    fn caps_gate_reads() {
        let mut h = SimHost::new(1).with_file("/etc/passwd", "x").deny_all();
        assert!(
            h.read_file("/etc/passwd")
                .unwrap_err()
                .contains("capability denied")
        );
        let mut h2 = SimHost::new(1).with_file("/data/x.txt", "y");
        h2.caps = CapTable {
            read_prefixes: vec!["/data/".into()],
        };
        assert!(h2.read_file("/data/x.txt").is_ok());
        assert!(h2.read_file("/etc/passwd").is_err());
    }
}
