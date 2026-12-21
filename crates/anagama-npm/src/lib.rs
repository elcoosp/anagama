//! `anagama-npm` resolver v0 (ADR-51, Q2 row): Node-style specifier resolution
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
    NotFound {
        spec: String,
        from: PathBuf,
    },
    NotExported {
        spec: String,
        package: PathBuf,
    },
    PackageImportNotDefined {
        spec: String,
        package: Option<PathBuf>,
    },
    InvalidConfig {
        path: PathBuf,
        msg: String,
    },
    UnsupportedDirImport {
        path: PathBuf,
    },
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
            ResolveError::PackageImportNotDefined { spec, package } => match package {
                Some(p) => write!(
                    f,
                    "ERR_PACKAGE_IMPORT_NOT_DEFINED: Package import specifier \"{spec}\" is not defined in package {}",
                    p.display()
                ),
                None => write!(
                    f,
                    "ERR_PACKAGE_IMPORT_NOT_DEFINED: Package import specifier \"{spec}\" is not defined"
                ),
            },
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

/// Lexically resolve symlinks in `path` (bounded), using the real
/// filesystem `readlink` seam. Missing components stay lexical, which
/// matches Node's realpath-then-fallback behavior for probes.
fn realpath(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut todo: std::collections::VecDeque<PathBuf> = path
        .components()
        .map(|c| PathBuf::from(c.as_os_str()))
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
                    && let Ok(t) = std::fs::read_link(&out)
                {
                    hops += 1;
                    let base = out.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    let joined = if t.is_absolute() { t } else { base.join(t) };
                    out.pop();
                    let comps: Vec<PathBuf> = joined
                        .components()
                        .map(|c| PathBuf::from(c.as_os_str()))
                        .collect();
                    for cc in comps.into_iter().rev() {
                        todo.push_front(cc);
                    }
                }
            }
        }
    }
    out
}

/// Nearest package.json `type` for `path`, walking up from its directory.
/// The nearest package.json wins even when it has no `type` (Node stops
/// there; it does not keep climbing). An unparsable nearest package.json
/// is an `ERR_INVALID_PACKAGE_CONFIG`, not "no type".
pub fn package_type(path: &Path) -> Result<Option<String>, ResolveError> {
    // Realpath the file first: the package scope belongs to the real
    // location, not the symlinked lexical path.
    let real = realpath(path);
    let Some(dir) = real.parent() else {
        return Ok(None);
    };
    let Some(pj) = nearest_package_json(dir) else {
        return Ok(None);
    };
    let Some(v) = read_json(&pj) else {
        return Err(ResolveError::InvalidConfig {
            path: pj,
            msg: "unparsable package.json".into(),
        });
    };
    Ok(v.get("type").and_then(|t| t.as_str()).map(str::to_string))
}

/// Format implied by the file itself: extension wins, then the nearest
/// package.json `type` (`module` => ESM, otherwise CJS).
pub fn format_of_path(path: &Path) -> Result<Format, ResolveError> {
    Ok(match path.extension().and_then(|e| e.to_str()) {
        Some("mjs") => Format::Esm,
        Some("cjs") => Format::Cjs,
        Some("json") => Format::Json,
        _ => match package_type(path)?.as_deref() {
            Some("module") => Format::Esm,
            _ => Format::Cjs,
        },
    })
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
            // Node's PACKAGE_TARGET_RESOLVE walks condition keys in
            // source order: unknown keys are skipped, `default`
            // always matches, and the first key whose target
            // resolves wins. The value type preserves order
            // (serde_json `preserve_order`).
            for (k, val) in map {
                if k != "default" && !conditions.iter().any(|c| c == k) {
                    continue;
                }
                if let Some(t) = resolve_target(val, conditions, capture, pkg_path)? {
                    return Ok(Some(t));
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
    // Node resolves symlinks before computing the package scope: a
    // symlinked entry is scoped by its real location, not its lexical
    // node_modules path.
    let real = realpath(from_dir);
    let mut dir = Some(real.as_path());
    while let Some(d) = dir {
        // Node's package scope stops at a node_modules boundary: a
        // package inside node_modules never inherits the enclosing
        // project's package.json.
        if d.file_name().map(|n| n == "node_modules").unwrap_or(false) {
            return None;
        }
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
                format: format_of_path(&found)?,
                path: found,
                package_json: Some(pjd),
            });
        }
        if let Some(found) = probe_file(&base, mode) {
            return Ok(Resolved {
                format: format_of_path(&found)?,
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
            format: format_of_path(&found)?,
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
        return Err(ResolveError::PackageImportNotDefined {
            spec: spec.into(),
            package: None,
        });
    };
    let Some(v) = read_json(&pj) else {
        return Err(ResolveError::InvalidConfig {
            path: pj,
            msg: "unparsable package.json".into(),
        });
    };
    let Some(imports) = v.get("imports") else {
        return Err(ResolveError::PackageImportNotDefined {
            spec: spec.into(),
            package: Some(pj),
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
                    format: format_of_path(&p)?,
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
        None => Err(ResolveError::PackageImportNotDefined {
            spec: spec.into(),
            package: Some(pj),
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
    let from_dir = from_file.parent().unwrap_or(Path::new("."));
    // LOAD_SELF_REFERENCE: a package resolves itself by name through
    // its own `exports` before any node_modules walk (Node
    // packageSelfResolve).
    if let Some(pj) = nearest_package_json(from_dir)
        && let Some(v) = read_json(&pj)
        && v.get("name").and_then(|n| n.as_str()) == Some(pkg_name.as_str())
        && let Some(exports) = v.get("exports")
    {
        let pkg_dir = pj.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        return match apply_exports(exports, &subpath, conditions, &pkg_dir, &pj)? {
            Some(p) if is_file(&p) => Ok(Resolved {
                format: format_of_path(&p)?,
                path: p,
                package_json: Some(pj),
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
    let mut dir = from_dir.to_path_buf();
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
                    // The node_modules walk is lexical (Node finds the
                    // package at the symlinked location), but the package
                    // scope is its real path: join exports targets against
                    // the same real directory package_type reports on.
                    let real_pkg_dir = realpath(&pkg_dir);
                    return match apply_exports(exports, &subpath, conditions, &real_pkg_dir, pj)? {
                        Some(p) if is_file(&p) => Ok(Resolved {
                            format: format_of_path(&p)?,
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
                                format: format_of_path(&found)?,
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
                        format: format_of_path(&found)?,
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

    pub(crate) struct Tree {
        pub(crate) root: PathBuf,
    }
    impl Tree {
        pub(crate) fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("anagama-npm-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/main.ts"), "import x from 'pkg'").unwrap();
            Self { root }
        }
        pub(crate) fn w(&self, rel: &str, content: &str) {
            let p = self.root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
        }
        pub(crate) fn from(&self) -> PathBuf {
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
    fn exports_conditions_follow_source_order() {
        // Node's PACKAGE_TARGET_RESOLVE walks condition keys in the
        // order written. `default` first therefore wins over
        // `import`/`require`, even though it is the fallback.
        let t = Tree::new("cond-order");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","exports":{".":{"default":"./def.js","import":"./esm.js","require":"./cjs.cjs"}}}"#,
        );
        t.w("node_modules/pkg/def.js", "module.exports = 1");
        t.w("node_modules/pkg/esm.js", "export default 1");
        t.w("node_modules/pkg/cjs.cjs", "module.exports = 1");
        let ri = resolve("pkg", &t.from(), Mode::Import, &[]).unwrap();
        assert!(ri.path.ends_with("def.js"), "{ri:?}");
        let rr = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert!(rr.path.ends_with("def.js"), "{rr:?}");
        // Reverse the order: the mode condition now comes first.
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","exports":{".":{"require":"./cjs.cjs","default":"./def.js"}}}"#,
        );
        let rr = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert!(rr.path.ends_with("cjs.cjs"), "{rr:?}");
        let ri = resolve("pkg", &t.from(), Mode::Import, &[]).unwrap();
        assert!(ri.path.ends_with("def.js"), "{ri:?}");
    }

    #[test]
    fn exports_unknown_condition_skipped_and_nested_fallthrough() {
        let t = Tree::new("cond-skip");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","exports":{".":{"browser":"./browser.js","import":"./esm.js"}}}"#,
        );
        t.w("node_modules/pkg/browser.js", "module.exports = 1");
        t.w("node_modules/pkg/esm.js", "export default 1");
        // `browser` is not active: skipped, not an error.
        let ri = resolve("pkg", &t.from(), Mode::Import, &[]).unwrap();
        assert!(ri.path.ends_with("esm.js"), "{ri:?}");
        let err = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap_err();
        assert!(matches!(err, ResolveError::NotExported { .. }), "{err:?}");
        // A matched key whose nested object resolves to nothing falls
        // through to the next key (Node continues on undefined).
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","exports":{".":{"import":{"browser":"./browser.js"},"default":"./def.js"}}}"#,
        );
        t.w("node_modules/pkg/def.js", "module.exports = 1");
        let ri = resolve("pkg", &t.from(), Mode::Import, &[]).unwrap();
        assert!(ri.path.ends_with("def.js"), "{ri:?}");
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
    fn package_type_walks_up_and_extensions_override() {
        let t = Tree::new("pkgtype");
        t.w("package.json", r#"{"type":"module"}"#);
        t.w("pkg/a.js", "export const a = 1");
        assert_eq!(
            package_type(&t.root.join("pkg/a.js")).unwrap().as_deref(),
            Some("module")
        );
        assert_eq!(
            format_of_path(&t.root.join("pkg/a.js")).unwrap(),
            Format::Esm
        );
        // Nearest package.json wins over the outer one.
        t.w("pkg/sub/package.json", r#"{"type":"commonjs"}"#);
        t.w("pkg/sub/b.js", "module.exports = 1");
        assert_eq!(
            format_of_path(&t.root.join("pkg/sub/b.js")).unwrap(),
            Format::Cjs
        );
        // Explicit extensions override the package type.
        t.w("pkg/c.cjs", "module.exports = 1");
        assert_eq!(
            format_of_path(&t.root.join("pkg/c.cjs")).unwrap(),
            Format::Cjs
        );
        t.w("pkg/d.mjs", "export default 1");
        assert_eq!(
            format_of_path(&t.root.join("pkg/d.mjs")).unwrap(),
            Format::Esm
        );
        // A nearest package.json without "type" stops the walk.
        t.w("other/e.js", "1");
        assert_eq!(
            format_of_path(&t.root.join("other/e.js")).unwrap(),
            Format::Esm
        );
        t.w("other/package.json", r#"{"name":"other"}"#);
        assert_eq!(package_type(&t.root.join("other/e.js")).unwrap(), None);
        assert_eq!(
            format_of_path(&t.root.join("other/e.js")).unwrap(),
            Format::Cjs
        );
        // Resolution reports the format of the resolved file's own scope.
        t.w("pkg/consumer.js", "import './a.js'");
        let r = resolve("./a.js", &t.root.join("pkg/consumer.js"), Mode::Import, &[]).unwrap();
        assert_eq!(r.format, Format::Esm);
    }

    #[test]
    fn imports_conditions_follow_mode() {
        let t = Tree::new("importscond");
        t.w(
            "package.json",
            r##"{"name":"root","imports":{"#dep":{"import":"./esm.js","require":"./cjs.cjs","default":"./def.js"}}}"##,
        );
        t.w("esm.js", "export default 1");
        t.w("cjs.cjs", "module.exports = 1");
        t.w("def.js", "module.exports = 1");
        let ri = resolve("#dep", &t.from(), Mode::Import, &[]).unwrap();
        assert!(ri.path.ends_with("esm.js"), "{ri:?}");
        let rr = resolve("#dep", &t.from(), Mode::Require, &[]).unwrap();
        assert!(rr.path.ends_with("cjs.cjs"), "{rr:?}");
    }

    #[test]
    fn node_modules_boundary_stops_type_walk() {
        let t = Tree::new("nmboundary");
        t.w("package.json", r#"{"type":"module"}"#);
        t.w("node_modules/pkg/x.js", "module.exports = 1");
        assert_eq!(
            package_type(&t.root.join("node_modules/pkg/x.js")).unwrap(),
            None
        );
        assert_eq!(
            format_of_path(&t.root.join("node_modules/pkg/x.js")).unwrap(),
            Format::Cjs
        );
        // The package's own config still applies inside its scope.
        t.w("node_modules/pkg/package.json", r#"{"type":"module"}"#);
        assert_eq!(
            package_type(&t.root.join("node_modules/pkg/x.js"))
                .unwrap()
                .as_deref(),
            Some("module")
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

    #[test]
    fn conditional_exports_source_order() {
        // Node walks condition keys in source order: `default` first
        // wins for both modes even though it is the fallback.
        let t = Tree::new("condprio");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"exports":{".":{"default":"./def.js","import":"./esm.js","require":"./cjs.cjs"}}}"#,
        );
        t.w("node_modules/pkg/def.js", "1");
        t.w("node_modules/pkg/esm.js", "1");
        t.w("node_modules/pkg/cjs.cjs", "1");
        let rr = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert!(rr.path.ends_with("def.js"), "{rr:?}");
        let ri = resolve("pkg", &t.from(), Mode::Import, &[]).unwrap();
        assert!(ri.path.ends_with("def.js"), "{ri:?}");
    }

    #[test]
    fn package_type_invalid_config_is_error() {
        let t = Tree::new("badtype");
        t.w("bad/package.json", "{ not json");
        t.w("bad/x.js", "1");
        let err = package_type(&t.root.join("bad/x.js")).unwrap_err();
        assert!(matches!(err, ResolveError::InvalidConfig { .. }), "{err:?}");
        assert!(format_of_path(&t.root.join("bad/x.js")).is_err());
        let rerr = resolve("../bad/x.js", &t.from(), Mode::Require, &[]).unwrap_err();
        assert!(
            matches!(rerr, ResolveError::InvalidConfig { .. }),
            "{rerr:?}"
        );
        // A valid package.json still resolves normally.
        t.w("ok/package.json", r#"{"type":"module"}"#);
        t.w("ok/y.js", "1");
        assert_eq!(
            format_of_path(&t.root.join("ok/y.js")).unwrap(),
            Format::Esm
        );
    }

    #[test]
    fn self_reference_uses_own_exports() {
        // Node packageSelfResolve: `mypkg` from inside mypkg resolves
        // through mypkg's own `exports`, without a node_modules copy.
        let t = Tree::new("selfref");
        t.w(
            "package.json",
            r#"{"name":"mypkg","exports":{".":"./index.js","./sub":"./sub.js"}}"#,
        );
        t.w("index.js", "module.exports = 1");
        t.w("sub.js", "module.exports = 2");
        let r = resolve("mypkg", &t.from(), Mode::Require, &[]).unwrap();
        assert!(r.path.ends_with("index.js"), "{r:?}");
        let s = resolve("mypkg/sub", &t.from(), Mode::Import, &[]).unwrap();
        assert!(s.path.ends_with("sub.js"), "{s:?}");
        // Unexported subpath is still encapsulated.
        let e = resolve("mypkg/secret", &t.from(), Mode::Require, &[]).unwrap_err();
        assert!(matches!(e, ResolveError::NotExported { .. }), "{e:?}");
    }

    #[test]
    fn unmapped_imports_reports_not_defined() {
        let t = Tree::new("impnotdef");
        t.w("package.json", r##"{"imports":{"#a":"./a.js"}}"##);
        t.w("a.js", "1");
        let e = resolve("#nope", &t.from(), Mode::Import, &[]).unwrap_err();
        assert!(
            matches!(e, ResolveError::PackageImportNotDefined { .. }),
            "{e:?}"
        );
        assert!(e.to_string().contains("ERR_PACKAGE_IMPORT_NOT_DEFINED"));
        // No package scope at all still reports the Node error code.
        let t2 = Tree::new("impnotdef2");
        let e2 = resolve("#nope", &t2.from(), Mode::Import, &[]).unwrap_err();
        assert!(
            matches!(
                e2,
                ResolveError::PackageImportNotDefined { package: None, .. }
            ),
            "{e2:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_package_dir_uses_realpath_for_exports() {
        // The node_modules walk finds the package lexically, but exports
        // targets (and package.json) are joined against its real path,
        // consistent with the realpath-based package scope.
        let t = Tree::new("pkgreal");
        t.w(
            "real/pkg/package.json",
            r#"{"name":"pkg","exports":{".":"./entry.js"}}"#,
        );
        t.w("real/pkg/entry.js", "module.exports = 1");
        let nm = t.root.join("node_modules");
        fs::create_dir_all(&nm).unwrap();
        std::os::unix::fs::symlink("../real/pkg", nm.join("pkg")).unwrap();
        let r = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        // The exports target is joined against the real package dir, not
        // the node_modules symlink (canonicalize absorbs the host's own
        // temp-dir symlinks, e.g. /var -> /private/var on macOS).
        assert_eq!(
            fs::canonicalize(&r.path).unwrap(),
            fs::canonicalize(t.root.join("real/pkg/entry.js")).unwrap(),
            "{r:?}"
        );
        assert!(!r.path.starts_with(t.root.join("node_modules")), "{r:?}");
        assert!(r.path.to_string_lossy().contains("/real/pkg/"), "{r:?}");
        // The package scope of the resolved file is the same real location.
        assert_eq!(
            package_type(&r.path).unwrap(),
            None,
            "nearest package.json has no type"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_realpath_applied_to_package_scope() {
        // Node resolves symlinks before computing the package scope: a
        // symlinked entry under node_modules is scoped by its real
        // location, not by the node_modules boundary.
        let t = Tree::new("realpath");
        t.w("app/package.json", r#"{"type":"module"}"#);
        t.w("app/lib/x.js", "export default 1");
        let pkg = t.root.join("app/node_modules/pkg");
        fs::create_dir_all(&pkg).unwrap();
        std::os::unix::fs::symlink("../../lib/x.js", pkg.join("x.js")).unwrap();
        let linked = pkg.join("x.js");
        // Lexical scope would stop at node_modules and report no type.
        assert_eq!(package_type(&linked).unwrap().as_deref(), Some("module"));
        assert_eq!(format_of_path(&linked).unwrap(), Format::Esm);
    }
}

// ---------------- .d.ts discovery + promotion-attempt logging (Q2) ----------------

#[derive(Debug, Clone, PartialEq)]
pub enum PromotionAttempt {
    /// Types found; promotion *would* be attempted by the Q8 pipeline.
    /// v0 only logs the attempt — no promotion is executed here.
    Ready { types: PathBuf },
    /// No declaration file found anywhere we look.
    NoTypes,
    /// JSON modules and other non-JS formats are not promotable.
    NotPromotable { reason: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PromotionOutcome {
    /// Entry compiled through the sealed pipeline (types present, all
    /// functions sealable after classification).
    Promoted { types: PathBuf, sealed_fns: usize },
    /// Logged attempt failed; package stays at its current rung.
    StayDynamic { reason: String },
}

/// Execute a logged promotion attempt (Q2 row): parse the resolved entry,
/// classify with anagama-seal, and lower through the sealed pipeline when
/// every function is S/G. Never executes untrusted code — compile only.
pub fn attempt_promotion(r: &Resolved, types: &Path) -> PromotionOutcome {
    let src = match std::fs::read_to_string(&r.path) {
        Ok(s) => s,
        Err(e) => {
            return PromotionOutcome::StayDynamic {
                reason: format!("unreadable entry: {e}"),
            };
        }
    };
    let outcome = anagama_syntax::parse_source(&src);
    let hard: Vec<&String> = outcome
        .errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .collect();
    if !hard.is_empty() {
        return PromotionOutcome::StayDynamic {
            reason: format!("parse: {}", hard[0]),
        };
    }
    let placements = anagama_seal::classify(&outcome.module);
    if placements
        .iter()
        .any(|p| p.rung == anagama_seal::Rung::Dynamic)
    {
        let dyn_fns: Vec<&str> = placements
            .iter()
            .filter(|p| p.rung == anagama_seal::Rung::Dynamic)
            .map(|p| p.function.as_str())
            .collect();
        return PromotionOutcome::StayDynamic {
            reason: format!(
                "implicit types in entry (dynamic rung): {}",
                dyn_fns.join(",")
            ),
        };
    }
    let resolved_types = anagama_types::from_syntax(&outcome.module, "anagama-npm:promotion");
    match anagama_lower::lower_module(&outcome.module, &resolved_types) {
        Ok(_) => PromotionOutcome::Promoted {
            types: types.to_path_buf(),
            sealed_fns: placements.len(),
        },
        Err(es) => PromotionOutcome::StayDynamic {
            reason: format!("sealed lowering: {}", es.join("; ")),
        },
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoverageEntry {
    pub spec: String,
    pub resolved: Option<Resolved>,
    pub error: Option<String>,
    pub types: Option<PathBuf>,
    pub promotion: PromotionAttempt,
    /// Executed attempt outcome (Some only when promotion was Ready).
    pub executed: Option<PromotionOutcome>,
}

fn types_from_exports(exports: &Json, pkg_dir: &Path, pkg_path: &Path) -> Option<PathBuf> {
    // Look for a "types" condition at the "." entry (exact key only in v0).
    let dot = match exports {
        Json::Object(m) => m.get(".")?,
        _ => return None,
    };
    let target = resolve_target(dot, &["types".to_string()], None, pkg_path).ok()??;
    let p = pkg_dir.join(&target);
    if is_file(&p) { Some(p) } else { None }
}

/// Discover declaration files for a resolved package entry, in Node/@types
/// lookup order: package.json `types`/`typings` field, exports "." types
/// condition, sibling `.d.ts` next to the entry file, `@types/<name>` in
/// enclosing node_modules, then `index.d.ts` at the package root.
pub fn discover_types(r: &Resolved) -> Option<PathBuf> {
    if r.format == Format::Json {
        return None;
    }
    let pj_path = r.package_json.clone()?;
    let pkg_dir = pj_path.parent()?.to_path_buf();
    let v = read_json(&pj_path)?;
    for field in ["types", "typings"] {
        if let Some(t) = v.get(field).and_then(|x| x.as_str()) {
            let p = pkg_dir.join(t);
            if is_file(&p) {
                return Some(p);
            }
        }
    }
    if let Some(exports) = v.get("exports")
        && let Some(p) = types_from_exports(exports, &pkg_dir, &pj_path)
    {
        return Some(p);
    }
    // sibling .d.ts
    let sibling = r.path.with_extension("d.ts");
    if is_file(&sibling) {
        return Some(sibling);
    }
    // @types/<name> (scoped packages map @scope/name -> @types/scope__name)
    if let Some(name) = v.get("name").and_then(|n| n.as_str()) {
        let types_name = if let Some(rest) = name.strip_prefix('@') {
            match rest.split_once('/') {
                Some((scope, pkg)) => format!("{scope}__{pkg}"),
                None => rest.to_string(),
            }
        } else {
            name.to_string()
        };
        let mut dir = Some(pkg_dir.clone());
        while let Some(d) = dir {
            let cand = d.join(format!("../@types/{types_name}"));
            // normalize .. segments lexically via components join is fine for existence checks
            for entry in ["index.d.ts", "index.d.mts"] {
                let p = cand.join(entry);
                if is_file(&p) {
                    return Some(p);
                }
            }
            dir = d.parent().map(|p| p.to_path_buf());
        }
    }
    let idx = pkg_dir.join("index.d.ts");
    if is_file(&idx) {
        return Some(idx);
    }
    None
}

pub fn promotion_attempt(r: &Resolved) -> PromotionAttempt {
    if r.format == Format::Json {
        return PromotionAttempt::NotPromotable {
            reason: "json module".into(),
        };
    }
    match discover_types(r) {
        Some(types) => PromotionAttempt::Ready { types },
        None => PromotionAttempt::NoTypes,
    }
}

/// Resolve a list of specifiers and log promotion attempts (v0: logging only).
pub fn coverage_report(
    specs: &[&str],
    from_file: &Path,
    mode: Mode,
    custom_conditions: &[&str],
) -> Vec<CoverageEntry> {
    specs
        .iter()
        .map(
            |spec| match resolve(spec, from_file, mode, custom_conditions) {
                Ok(r) => {
                    let promotion = promotion_attempt(&r);
                    let types = match &promotion {
                        PromotionAttempt::Ready { types } => Some(types.clone()),
                        _ => None,
                    };
                    let executed = types.as_ref().map(|tp| attempt_promotion(&r, tp));
                    CoverageEntry {
                        spec: (*spec).to_string(),
                        resolved: Some(r),
                        error: None,
                        types,
                        promotion,
                        executed,
                    }
                }
                Err(e) => CoverageEntry {
                    spec: (*spec).to_string(),
                    resolved: None,
                    error: Some(e.to_string()),
                    types: None,
                    promotion: PromotionAttempt::NoTypes,
                    executed: None,
                },
            },
        )
        .collect()
}

pub fn render_coverage(entries: &[CoverageEntry]) -> String {
    let mut s =
        String::from("anagama coverage (promotion attempts are logged, not executed in v0)\n");
    for e in entries {
        match &e.resolved {
            Some(r) => {
                let promo = match &e.promotion {
                    PromotionAttempt::Ready { types } => {
                        format!("ready(types={})", types.display())
                    }
                    PromotionAttempt::NoTypes => "no-types".to_string(),
                    PromotionAttempt::NotPromotable { reason } => {
                        format!("not-promotable({reason})")
                    }
                };
                let exec = match &e.executed {
                    Some(PromotionOutcome::Promoted { sealed_fns, .. }) => {
                        format!(" executed=Promoted({sealed_fns} fns)")
                    }
                    Some(PromotionOutcome::StayDynamic { reason }) => {
                        format!(" executed=StayDynamic({reason})")
                    }
                    None => String::new(),
                };
                s.push_str(&format!(
                    "{} -> {} [{:?}] promotion={promo}{exec}\n",
                    e.spec,
                    r.path.display(),
                    r.format
                ));
            }
            None => s.push_str(&format!(
                "{} -> ERROR {}\n",
                e.spec,
                e.error.clone().unwrap_or_default()
            )),
        }
    }
    s
}

#[cfg(test)]
mod types_tests {
    use super::tests::Tree;
    use super::*;

    #[test]
    fn discovers_types_field_and_sibling_and_at_types() {
        let t = Tree::new("types");
        // package with explicit types field
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js","types":"index.d.ts"}"#,
        );
        t.w("node_modules/pkg/index.js", "module.exports=1");
        t.w("node_modules/pkg/index.d.ts", "declare const x: number;");
        let r = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            promotion_attempt(&r),
            PromotionAttempt::Ready {
                types: t.root.join("node_modules/pkg/index.d.ts")
            }
        );

        // sibling .d.ts only
        let t2 = Tree::new("types2");
        t2.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"lib.js"}"#,
        );
        t2.w("node_modules/pkg/lib.js", "1");
        t2.w("node_modules/pkg/lib.d.ts", "declare const y: number;");
        let r2 = resolve("pkg", &t2.from(), Mode::Require, &[]).unwrap();
        assert!(matches!(
            promotion_attempt(&r2),
            PromotionAttempt::Ready { .. }
        ));

        // @types fallback
        let t3 = Tree::new("types3");
        t3.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js"}"#,
        );
        t3.w("node_modules/pkg/index.js", "1");
        t3.w(
            "node_modules/@types/pkg/index.d.ts",
            "declare const z: number;",
        );
        let r3 = resolve("pkg", &t3.from(), Mode::Require, &[]).unwrap();
        let at_types = promotion_attempt(&r3);
        assert!(
            matches!(&at_types, PromotionAttempt::Ready { types } if types.ends_with("@types/pkg/index.d.ts")),
            "{at_types:?}"
        );

        // coverage report renders all three states
        let cov = coverage_report(&["pkg", "missing-pkg"], &t3.from(), Mode::Require, &[]);
        let text = render_coverage(&cov);
        assert!(text.contains("promotion=ready"), "{text}");
        assert!(text.contains("ERROR"), "{text}");
    }
}

#[cfg(test)]
mod promotion_tests {
    use super::tests::Tree;
    use super::*;

    #[test]
    fn promotion_executes_for_typed_entry() {
        let t = Tree::new("promo");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.ts","types":"index.d.ts"}"#,
        );
        t.w(
            "node_modules/pkg/index.ts",
            "export function dbl(x: number): number { return x * 2; }\n",
        );
        t.w(
            "node_modules/pkg/index.d.ts",
            "export declare function dbl(x: number): number;",
        );
        let cov = coverage_report(&["pkg"], &t.from(), Mode::Require, &[]);
        match &cov[0].executed {
            Some(PromotionOutcome::Promoted { sealed_fns, .. }) => assert!(*sealed_fns >= 1),
            other => panic!("expected Promoted, got {other:?}"),
        }
        assert!(render_coverage(&cov).contains("executed=Promoted"));
    }

    #[test]
    fn promotion_stays_dynamic_for_untyped_entry() {
        let t = Tree::new("promo2");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js","types":"index.d.ts"}"#,
        );
        t.w(
            "node_modules/pkg/index.js",
            "function dbl(x) { return x * 2; }\nmodule.exports = dbl;\n",
        );
        t.w(
            "node_modules/pkg/index.d.ts",
            "declare function dbl(x: number): number;",
        );
        let cov = coverage_report(&["pkg"], &t.from(), Mode::Require, &[]);
        match &cov[0].executed {
            Some(PromotionOutcome::StayDynamic { reason }) => {
                assert!(reason.contains("implicit"), "{reason}")
            }
            other => panic!("expected StayDynamic, got {other:?}"),
        }
    }
}
