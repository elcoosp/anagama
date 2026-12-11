//! `tsn-npm` resolver v0 (ADR-51, Q2 row): Node-style specifier resolution
//! over a local filesystem tree — bare specifiers via node_modules walk-up,
//! package.json `exports` (exact, conditional, pattern) and `main`,
//! `#imports`, format detection (.mjs/.cjs/package type). No network, no
//! .d.ts discovery yet (promotion pipeline is later Q8 work).

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    Esm,
    Cjs,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Import,
    Require,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub path: PathBuf,
    pub format: Format,
    pub package_json: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResolveError {
    NotFound { spec: String, from: PathBuf },
    NotExported { spec: String, package: PathBuf },
    InvalidConfig { path: PathBuf, msg: String },
    UnsupportedDirImport { path: PathBuf },
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResolveError::NotFound { spec, from } => {
                write!(
                    f,
                    "MODULE_NOT_FOUND: cannot resolve '{spec}' from {}",
                    from.display()
                )
            }
            ResolveError::NotExported { spec, package } => write!(
                f,
                "ERR_PACKAGE_PATH_NOT_EXPORTED: '{spec}' is not exported by {}",
                package.display()
            ),
            ResolveError::InvalidConfig { path, msg } => {
                write!(f, "ERR_INVALID_PACKAGE_CONFIG: {}: {msg}", path.display())
            }
            ResolveError::UnsupportedDirImport { path } => {
                write!(
                    f,
                    "ERR_UNSUPPORTED_DIR_IMPORT: directory import {}",
                    path.display()
                )
            }
        }
    }
}
impl std::error::Error for ResolveError {}

fn read_json(path: &Path) -> Option<Json> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn is_file(p: &Path) -> bool {
    p.is_file()
}

fn format_of(path: &Path, package_json: Option<&Path>) -> Format {
    match path.extension().and_then(|e| e.to_str()) {
        Some("mjs") => Format::Esm,
        Some("cjs") => Format::Cjs,
        Some("json") => Format::Json,
        _ => {
            if let Some(pj) = package_json
                && let Some(v) = read_json(pj)
                && v.get("type").and_then(|t| t.as_str()) == Some("module")
            {
                return Format::Esm;
            }
            Format::Cjs
        }
    }
}

fn active_conditions(mode: Mode, custom: &[&str]) -> Vec<String> {
    let mut v = vec!["node".to_string()];
    v.push(match mode {
        Mode::Import => "import".into(),
        Mode::Require => "require".into(),
    });
    for c in custom {
        v.push((*c).to_string());
    }
    v.push("default".into());
    v
}

/// Resolve a conditional-exports target value. Returns the chosen target
/// string (with `*` substituted) or None if not exported / no condition hit.
fn resolve_target(
    target: &Json,
    conditions: &[String],
    capture: Option<&str>,
    pkg_path: &Path,
) -> Result<Option<String>, ResolveError> {
    match target {
        Json::String(s) => {
            if !s.starts_with("./") && s != "." {
                return Err(ResolveError::InvalidConfig {
                    path: pkg_path.to_path_buf(),
                    msg: format!("exports target must start with ./: {s}"),
                });
            }
            Ok(Some(match capture {
                Some(cap) => s.replace('*', cap),
                None => s.clone(),
            }))
        }
        Json::Null => Ok(None),
        Json::Array(items) => {
            for item in items {
                match resolve_target(item, conditions, capture, pkg_path)? {
                    Some(t) => return Ok(Some(t)),
                    None => continue,
                }
            }
            Ok(None)
        }
        Json::Object(map) => {
            for (key, val) in map {
                if key == "default" || conditions.iter().any(|c| c == key) {
                    return resolve_target(val, conditions, capture, pkg_path);
                }
            }
            Ok(None)
        }
        _ => Err(ResolveError::InvalidConfig {
            path: pkg_path.to_path_buf(),
            msg: "exports target must be string/object/array".into(),
        }),
    }
}

fn apply_exports(
    exports: &Json,
    subpath: &str,
    conditions: &[String],
    pkg_dir: &Path,
    pkg_path: &Path,
) -> Result<Option<PathBuf>, ResolveError> {
    let key = if subpath.is_empty() {
        ".".to_string()
    } else {
        format!("./{subpath}")
    };
    let target_json: Option<&Json> = match exports {
        Json::String(_) | Json::Array(_) => {
            if key != "." {
                return Ok(None);
            }
            Some(exports)
        }
        Json::Object(map) => {
            let has_subpath_keys = map.keys().any(|k| k.starts_with('.'));
            if !has_subpath_keys {
                // conditional map for "."
                if key != "." {
                    return Ok(None);
                }
                Some(exports)
            } else if let Some(v) = map.get(&key) {
                Some(v)
            } else {
                // pattern keys: longest prefix wins (Node rule)
                let mut best: Option<(usize, &String, &Json)> = None;
                for (k, v) in map {
                    if let Some(star) = k.find('*') {
                        let (pre, post) = (&k[..star], &k[star + 1..]);
                        if key.starts_with(pre)
                            && key.ends_with(post)
                            && key.len() >= pre.len() + post.len()
                        {
                            let cand = (pre.len(), k, v);
                            if best.map(|(bl, _, _)| cand.0 > bl).unwrap_or(true) {
                                best = Some(cand);
                            }
                        }
                    }
                }
                match best {
                    Some((_, k, v)) => {
                        let star = k.find('*').unwrap();
                        let pre = &k[..star];
                        let post = &k[star + 1..];
                        let cap = &key[pre.len()..key.len() - post.len()];
                        return match resolve_target(v, conditions, Some(cap), pkg_path)? {
                            Some(t) => Ok(Some(pkg_dir.join(t))),
                            None => Ok(None),
                        };
                    }
                    None => return Ok(None),
                }
            }
        }
        _ => {
            return Err(ResolveError::InvalidConfig {
                path: pkg_path.to_path_buf(),
                msg: "exports must be string/object/array".into(),
            });
        }
    };
    match resolve_target(target_json.unwrap(), conditions, None, pkg_path)? {
        Some(t) => Ok(Some(pkg_dir.join(t))),
        None => Ok(None),
    }
}

fn probe_file(base: &Path, mode: Mode) -> Option<PathBuf> {
    if is_file(base) {
        return Some(base.to_path_buf());
    }
    if mode == Mode::Require {
        for ext in ["js", "json", "node"] {
            let cand = base.with_extension(ext);
            if is_file(&cand) {
                return Some(cand);
            }
        }
        // directory: index probing (CJS only)
        if base.is_dir() {
            for name in ["index.js", "index.json", "index.node"] {
                let cand = base.join(name);
                if is_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn nearest_package_json(from_dir: &Path) -> Option<PathBuf> {
    let mut dir = Some(from_dir);
    while let Some(d) = dir {
        let cand = d.join("package.json");
        if is_file(&cand) {
            return Some(cand);
        }
        dir = d.parent();
    }
    None
}

fn resolve_relative(spec: &str, from_file: &Path, mode: Mode) -> Result<Resolved, ResolveError> {
    let from_dir = from_file.parent().unwrap_or(Path::new("."));
    let base = if spec.starts_with('/') {
        PathBuf::from(spec)
    } else {
        from_dir.join(spec)
    };
    let pj = nearest_package_json(from_dir);
    if base.is_dir() {
        if mode == Mode::Import {
            return Err(ResolveError::UnsupportedDirImport { path: base });
        }
        // CJS directory: package.json main or index probing
        let pjd = base.join("package.json");
        if is_file(&pjd)
            && let Some(v) = read_json(&pjd)
            && let Some(main) = v.get("main").and_then(|m| m.as_str())
            && let Some(found) = probe_file(&base.join(main), mode)
        {
            return Ok(Resolved {
                format: format_of(&found, Some(&pjd)),
                path: found,
                package_json: Some(pjd),
            });
        }
        if let Some(found) = probe_file(&base, mode) {
            return Ok(Resolved {
                format: format_of(&found, pj.as_deref()),
                path: found,
                package_json: pj,
            });
        }
        return Err(ResolveError::NotFound {
            spec: spec.into(),
            from: from_file.to_path_buf(),
        });
    }
    match probe_file(&base, mode) {
        Some(found) => Ok(Resolved {
            format: format_of(&found, pj.as_deref()),
            path: found,
            package_json: pj,
        }),
        None => Err(ResolveError::NotFound {
            spec: spec.into(),
            from: from_file.to_path_buf(),
        }),
    }
}

fn resolve_imports(
    spec: &str,
    from_file: &Path,
    conditions: &[String],
) -> Result<Resolved, ResolveError> {
    let from_dir = from_file.parent().unwrap_or(Path::new("."));
    let Some(pj) = nearest_package_json(from_dir) else {
        return Err(ResolveError::NotFound {
            spec: spec.into(),
            from: from_file.to_path_buf(),
        });
    };
    let Some(v) = read_json(&pj) else {
        return Err(ResolveError::InvalidConfig {
            path: pj,
            msg: "unparsable package.json".into(),
        });
    };
    let Some(imports) = v.get("imports") else {
        return Err(ResolveError::NotFound {
            spec: spec.into(),
            from: from_file.to_path_buf(),
        });
    };
    let pkg_root = pj.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    // exact then pattern
    let mut chosen: Option<String> = None;
    if let Json::Object(map) = imports {
        if let Some(t) = map.get(spec) {
            chosen = resolve_target(t, conditions, None, &pj)?;
        } else {
            let mut best: Option<(usize, String, Json)> = None;
            for (k, val) in map {
                if let Some(star) = k.find('*') {
                    let (pre, post) = (&k[..star], &k[star + 1..]);
                    if spec.starts_with(pre) && spec.ends_with(post) {
                        let cap = &spec[pre.len()..spec.len() - post.len()];
                        if let Ok(Some(t)) = resolve_target(val, conditions, Some(cap), &pj)
                            && best
                                .as_ref()
                                .map(|(bl, _, _)| pre.len() > *bl)
                                .unwrap_or(true)
                        {
                            best = Some((pre.len(), t, val.clone()));
                        }
                    }
                }
            }
            if let Some((_, t, _)) = best {
                chosen = Some(t);
            }
        }
    }
    match chosen {
        Some(t) => {
            let p = pkg_root.join(&t);
            if is_file(&p) {
                Ok(Resolved {
                    format: format_of(&p, Some(&pj)),
                    path: p,
                    package_json: Some(pj),
                })
            } else {
                Err(ResolveError::NotFound {
                    spec: spec.into(),
                    from: from_file.to_path_buf(),
                })
            }
        }
        None => Err(ResolveError::NotFound {
            spec: spec.into(),
            from: from_file.to_path_buf(),
        }),
    }
}

fn resolve_bare(
    spec: &str,
    from_file: &Path,
    mode: Mode,
    conditions: &[String],
) -> Result<Resolved, ResolveError> {
    let (pkg_name, subpath) = if let Some(rest) = spec.strip_prefix('@') {
        match rest.split_once('/') {
            Some((scope, rem)) => match rem.split_once('/') {
                Some((name, sub)) => (format!("@{scope}/{name}"), sub.to_string()),
                None => (format!("@{scope}/{rem}"), String::new()),
            },
            None => (spec.to_string(), String::new()),
        }
    } else {
        match spec.split_once('/') {
            Some((name, sub)) => (name.to_string(), sub.to_string()),
            None => (spec.to_string(), String::new()),
        }
    };
    let mut dir = from_file
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    loop {
        let pkg_dir = dir.join("node_modules").join(&pkg_name);
        if pkg_dir.is_dir() {
            let pj = pkg_dir.join("package.json");
            let pj_some = if is_file(&pj) { Some(pj.clone()) } else { None };
            if let Some(pj) = &pj_some {
                let v = read_json(pj).ok_or_else(|| ResolveError::InvalidConfig {
                    path: pj.clone(),
                    msg: "unparsable package.json".into(),
                })?;
                if let Some(exports) = v.get("exports") {
                    return match apply_exports(exports, &subpath, conditions, &pkg_dir, pj)? {
                        Some(p) if is_file(&p) => Ok(Resolved {
                            format: format_of(&p, Some(pj)),
                            path: p,
                            package_json: pj_some,
                        }),
                        Some(p) => Err(ResolveError::NotFound {
                            spec: spec.into(),
                            from: p,
                        }),
                        None => Err(ResolveError::NotExported {
                            spec: spec.into(),
                            package: pkg_dir,
                        }),
                    };
                }
                if subpath.is_empty() {
                    // legacy main
                    let main = v.get("main").and_then(|m| m.as_str()).unwrap_or("index.js");
                    match probe_file(&pkg_dir.join(main), mode) {
                        Some(found) => {
                            return Ok(Resolved {
                                format: format_of(&found, Some(pj)),
                                path: found,
                                package_json: pj_some,
                            });
                        }
                        None => {
                            return Err(ResolveError::NotFound {
                                spec: spec.into(),
                                from: pkg_dir,
                            });
                        }
                    }
                }
            }
            // no package.json (or no exports): subpath/main probing
            let base = if subpath.is_empty() {
                pkg_dir.join("index.js")
            } else {
                pkg_dir.join(&subpath)
            };
            match probe_file(&base, mode) {
                Some(found) => {
                    return Ok(Resolved {
                        format: format_of(&found, pj_some.as_deref()),
                        path: found,
                        package_json: pj_some,
                    });
                }
                None => {
                    return Err(ResolveError::NotFound {
                        spec: spec.into(),
                        from: pkg_dir,
                    });
                }
            }
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => break,
        }
    }
    Err(ResolveError::NotFound {
        spec: spec.into(),
        from: from_file.to_path_buf(),
    })
}

/// Node-style resolution entry point.
/// `from_file` is the importing file (need not exist for relative cases
/// where only its directory matters, but conventionally it does).
pub fn resolve(
    spec: &str,
    from_file: &Path,
    mode: Mode,
    custom_conditions: &[&str],
) -> Result<Resolved, ResolveError> {
    let conditions = active_conditions(mode, custom_conditions);
    if spec.starts_with('#') {
        return resolve_imports(spec, from_file, &conditions);
    }
    if spec.starts_with("./")
        || spec.starts_with("../")
        || spec.starts_with('/')
        || spec == "."
        || spec == ".."
    {
        return resolve_relative(spec, from_file, mode);
    }
    resolve_bare(spec, from_file, mode, &conditions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Tree {
        root: PathBuf,
    }
    impl Tree {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir().join(format!("tsn-npm-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/main.ts"), "import x from 'pkg'").unwrap();
            Self { root }
        }
        fn w(&self, rel: &str, content: &str) {
            let p = self.root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
        }
        fn from(&self) -> PathBuf {
            self.root.join("src/main.ts")
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn bare_main_and_format() {
        let t = Tree::new("main");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"lib/main.js"}"#,
        );
        t.w("node_modules/pkg/lib/main.js", "module.exports = 1");
        let r = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(r.format, Format::Cjs);
        assert!(r.path.ends_with("lib/main.js"), "{r:?}");
    }

    #[test]
    fn exports_conditionals_and_encapsulation() {
        let t = Tree::new("exports");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","exports":{".":{"import":"./esm.js","require":"./cjs.cjs","default":"./def.js"},"./extra":"./extra.js","./secret":"./secret.js"}}"#,
        );
        t.w("node_modules/pkg/esm.js", "export default 1");
        t.w("node_modules/pkg/cjs.cjs", "module.exports = 1");
        t.w("node_modules/pkg/def.js", "module.exports = 1");
        t.w("node_modules/pkg/extra.js", "module.exports = 1");
        t.w("node_modules/pkg/secret.js", "module.exports = 1");
        let ri = resolve("pkg", &t.from(), Mode::Import, &[]).unwrap();
        assert!(
            ri.path.ends_with("esm.js") && ri.format == Format::Cjs,
            "{ri:?}"
        ); // .js without type => CJS format even via import cond
        let rr = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert!(
            rr.path.ends_with("cjs.cjs") && rr.format == Format::Cjs,
            "{rr:?}"
        );
        let rx = resolve("pkg/extra", &t.from(), Mode::Require, &[]).unwrap();
        assert!(rx.path.ends_with("extra.js"), "{rx:?}");
        let err = resolve("pkg/other", &t.from(), Mode::Require, &[]).unwrap_err();
        assert!(matches!(err, ResolveError::NotExported { .. }), "{err:?}");
    }

    #[test]
    fn pattern_exports_and_imports() {
        let t = Tree::new("pattern");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","type":"module","exports":{"./features/*.js":"./src/features/*.js"}}"#,
        );
        t.w(
            "node_modules/pkg/src/features/alpha.js",
            "export const a = 1",
        );
        t.w(
            "package.json",
            r##"{"name":"root","imports":{"#feat":"./node_modules/pkg/src/features/alpha.js"}}"##,
        );
        let r = resolve("pkg/features/alpha.js", &t.from(), Mode::Import, &[]).unwrap();
        assert!(
            r.path.ends_with("alpha.js") && r.format == Format::Esm,
            "{r:?}"
        );
        let h = resolve("#feat", &t.from(), Mode::Import, &[]).unwrap();
        assert!(h.path.ends_with("alpha.js"), "{h:?}");
    }

    #[test]
    fn relative_and_walkup_shadowing() {
        let t = Tree::new("walkup");
        t.w("node_modules/pkg/package.json", r#"{"main":"v1.js"}"#);
        t.w("node_modules/pkg/v1.js", "1");
        t.w("src/node_modules/pkg/package.json", r#"{"main":"v2.js"}"#);
        t.w("src/node_modules/pkg/v2.js", "2");
        let r = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert!(
            r.path.ends_with("v2.js"),
            "nearest node_modules must win: {r:?}"
        );
        let rel = resolve("./main.ts", &t.from(), Mode::Import, &[]).unwrap();
        assert!(rel.path.ends_with("main.ts"), "{rel:?}");
        let err = resolve("./nope.js", &t.from(), Mode::Import, &[]).unwrap_err();
        assert!(matches!(err, ResolveError::NotFound { .. }), "{err:?}");
        t.w("src/sub/package.json", r#"{"main":"entry.js"}"#);
        t.w("src/sub/entry.js", "1");
        let dirm = resolve("./sub", &t.from(), Mode::Import, &[]);
        // CJS require resolves directory main; ESM import must still refuse dirs.
        let r2 = resolve("./sub", &t.from(), Mode::Require, &[]).unwrap();
        assert!(r2.path.ends_with("entry.js"), "{r2:?}");
        assert!(
            matches!(dirm, Err(ResolveError::UnsupportedDirImport { .. })),
            "{dirm:?}"
        );
    }

    #[test]
    fn custom_condition_wins_by_order() {
        let t = Tree::new("cond");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"exports":{".":{"browser":"./browser.js","default":"./node.js"}}}"#,
        );
        t.w("node_modules/pkg/browser.js", "1");
        t.w("node_modules/pkg/node.js", "1");
        let rd = resolve("pkg", &t.from(), Mode::Require, &["browser"]).unwrap();
        assert!(rd.path.ends_with("browser.js"), "{rd:?}");
        let rn = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert!(rn.path.ends_with("node.js"), "{rn:?}");
    }
}
