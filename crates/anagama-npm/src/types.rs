//! `.d.ts` / `@types` discovery and `typesVersions` mapping (ADR-51, Q8).
//!
//! Lookup order for a resolved package entry:
//! 1. `typesVersions` mapping for the imported subpath
//! 2. `types` / `typings` fields (root entry only)
//! 3. a matching `exports` `types` condition (exact, conditional, pattern)
//! 4. sibling declaration next to the resolved entry (`.d.ts`/`.d.mts`/`.d.cts`)
//! 5. `@types/<name>` (`@scope/name` -> `@types/scope__name`)
//! 6. `index.d.ts` at the package root (root entry only)
//!
//! Every target read is constrained to its package root: `..` or absolute
//! targets are an explicit `InvalidConfig` error rather than a read outside
//! the package. Malformed `typesVersions` shapes are explicit errors too.

use crate::{
    Format, Mode, ResolveError, Resolved, active_conditions, is_file, read_json, resolve_target,
};
use serde_json::Value as Json;
use std::cmp::Ordering;
use std::path::{Component, Path, PathBuf};

/// TypeScript version used for `typesVersions` range selection when the
/// caller does not pass one explicitly.
pub const TYPESCRIPT_VERSION: &str = "5.9.0";

#[derive(Debug, Clone, PartialEq)]
pub enum PromotionAttempt {
    /// Types found; the promotion pipeline will try to compile the entry as S/G.
    Ready { types: PathBuf },
    /// No declaration file found anywhere we look.
    NoTypes,
    /// JSON modules and other non-JS formats are not promotable.
    NotPromotable { reason: String },
    /// Package types metadata is malformed or escapes the package root.
    InvalidConfig { path: PathBuf, msg: String },
}

fn invalid(path: &Path, msg: impl Into<String>) -> ResolveError {
    ResolveError::InvalidConfig {
        path: path.to_path_buf(),
        msg: msg.into(),
    }
}

/// Join a package-relative declaration target, rejecting absolute paths and
/// any `..` traversal so discovery never reads outside the package root.
fn safe_join(root: &Path, rel: &str, pkg_path: &Path) -> Result<PathBuf, ResolveError> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(invalid(
            pkg_path,
            format!("types target escapes package root: {rel}"),
        ));
    }
    Ok(root.join(rel_path))
}

/// Probe a declaration file at `base`: an existing file, a directory
/// (`index.d.*`), or a JS-ish path whose extension is replaced by a
/// declaration extension.
fn probe_types_file(base: &Path) -> Option<PathBuf> {
    if is_file(base) {
        return Some(base.to_path_buf());
    }
    if base.is_dir() {
        for name in ["index.d.ts", "index.d.mts", "index.d.cts"] {
            let p = base.join(name);
            if is_file(&p) {
                return Some(p);
            }
        }
        return None;
    }
    match base.extension().and_then(|e| e.to_str()) {
        Some("mjs") => [base.with_extension("d.mts"), base.with_extension("d.ts")]
            .into_iter()
            .find(|p| is_file(p)),
        Some("cjs") => [base.with_extension("d.cts"), base.with_extension("d.ts")]
            .into_iter()
            .find(|p| is_file(p)),
        Some("js") | Some("jsx") | Some("ts") | Some("tsx") | Some("mts") | Some("cts") => [
            base.with_extension("d.ts"),
            base.with_extension("d.mts"),
            base.with_extension("d.cts"),
        ]
        .into_iter()
        .find(|p| is_file(p)),
        Some(_) => {
            let p = base.with_extension("d.ts");
            is_file(&p).then_some(p)
        }
        None => {
            let mut s = base.as_os_str().to_os_string();
            s.push(".d.ts");
            let p = PathBuf::from(s);
            is_file(&p).then_some(p)
        }
    }
}

/// Sibling declaration for a resolved entry file. `.mjs` prefers `.d.mts`,
/// `.cjs` prefers `.d.cts`, everything else uses `.d.ts`.
fn sibling_declaration(entry: &Path) -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = match entry.extension().and_then(|e| e.to_str()) {
        Some("mjs") => vec![entry.with_extension("d.mts"), entry.with_extension("d.ts")],
        Some("cjs") => vec![entry.with_extension("d.cts"), entry.with_extension("d.ts")],
        _ => vec![entry.with_extension("d.ts")],
    };
    candidates.into_iter().find(|p| is_file(p))
}

/// Pick the `exports` value addressing `subpath` (exact key first, then the
/// longest matching pattern key) together with the `*` capture, if any.
fn exports_subpath_value<'a>(
    exports: &'a Json,
    subpath: &str,
) -> Option<(&'a Json, Option<String>)> {
    let key = if subpath.is_empty() {
        ".".to_string()
    } else {
        format!("./{subpath}")
    };
    match exports {
        Json::String(_) | Json::Array(_) => (key == ".").then_some((exports, None)),
        Json::Object(map) => {
            let has_subpath_keys = map.keys().any(|k| k.starts_with('.'));
            if !has_subpath_keys {
                return (key == ".").then_some((exports, None));
            }
            if let Some(v) = map.get(&key) {
                return Some((v, None));
            }
            let mut best: Option<(usize, &String, &Json)> = None;
            for (k, v) in map {
                if let Some(star) = k.find('*') {
                    let (pre, post) = (&k[..star], &k[star + 1..]);
                    if key.starts_with(pre)
                        && key.ends_with(post)
                        && key.len() >= pre.len() + post.len()
                        && best.map(|(bl, _, _)| pre.len() > bl).unwrap_or(true)
                    {
                        best = Some((pre.len(), k, v));
                    }
                }
            }
            let (_, k, v) = best?;
            let star = k.find('*')?;
            let (pre, post) = (&k[..star], &k[star + 1..]);
            let cap = &key[pre.len()..key.len() - post.len()];
            Some((v, Some(cap.to_string())))
        }
        _ => None,
    }
}

/// Walk an exports target looking specifically for a `types` (or
/// `types@range`) condition. Conditional branches that are active are
/// descended through so `{"import": {"types": ...}}` works; branches that
/// only resolve to JS are ignored so the sibling fallback still runs.
fn find_types_target(
    target: &Json,
    conditions: &[String],
    capture: Option<&str>,
    pkg_path: &Path,
    ts_version: &str,
) -> Result<Option<String>, ResolveError> {
    match target {
        Json::String(_) | Json::Null => Ok(None),
        Json::Array(items) => {
            for item in items {
                if let Some(t) = find_types_target(item, conditions, capture, pkg_path, ts_version)?
                {
                    return Ok(Some(t));
                }
            }
            Ok(None)
        }
        Json::Object(map) => {
            for (k, val) in map {
                let types_key = if k == "types" {
                    true
                } else if let Some(range) = k.strip_prefix("types@") {
                    range_matches(range, ts_version, pkg_path)?
                } else {
                    false
                };
                if types_key {
                    if let Some(t) = resolve_target(val, conditions, capture, pkg_path)? {
                        return Ok(Some(t));
                    }
                } else if !k.starts_with("types@")
                    && (k == "default" || conditions.iter().any(|c| c == k))
                    && let Some(t) =
                        find_types_target(val, conditions, capture, pkg_path, ts_version)?
                {
                    return Ok(Some(t));
                }
            }
            Ok(None)
        }
        _ => Err(invalid(
            pkg_path,
            "exports target must be string/object/array",
        )),
    }
}

fn version_parts(v: &str) -> Option<Vec<u64>> {
    let cleaned = v.trim().trim_start_matches('v');
    if cleaned.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for p in cleaned.split('.') {
        let digits: String = p.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        parts.push(digits.parse().ok()?);
    }
    Some(parts)
}

fn cmp_versions(a: &[u64], b: &[u64]) -> Ordering {
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            Ordering::Equal => continue,
            o => return o,
        }
    }
    Ordering::Equal
}

fn prefix_eq(a: &[u64], b: &[u64]) -> bool {
    (0..b.len()).all(|i| a.get(i).copied().unwrap_or(0) == b[i])
}

/// Match a TypeScript-style version range against `version`. Supports `*`,
/// `||` alternatives, whitespace-separated comparators `>= > <= < = ^ ~`
/// and bare versions (prefix match, so `5.9` matches `5.9.0`).
fn range_matches(range: &str, version: &str, pkg_path: &Path) -> Result<bool, ResolveError> {
    let Some(v) = version_parts(version) else {
        return Err(invalid(
            pkg_path,
            format!("unsupported TypeScript version: {version}"),
        ));
    };
    let range = range.trim();
    if range == "*" {
        return Ok(true);
    }
    for alt in range.split("||") {
        let alt = alt.trim();
        let comparators: Vec<&str> = alt.split_whitespace().collect();
        if comparators.is_empty() {
            return Err(invalid(
                pkg_path,
                format!("unsupported typesVersions range: {range}"),
            ));
        }
        let mut all = true;
        for comp in comparators {
            let (op, ver) = if let Some(r) = comp.strip_prefix(">=") {
                (">=", r)
            } else if let Some(r) = comp.strip_prefix("<=") {
                ("<=", r)
            } else if let Some(r) = comp.strip_prefix('>') {
                (">", r)
            } else if let Some(r) = comp.strip_prefix('<') {
                ("<", r)
            } else if let Some(r) = comp.strip_prefix('=') {
                ("=", r)
            } else if let Some(r) = comp.strip_prefix('^') {
                ("^", r)
            } else if let Some(r) = comp.strip_prefix('~') {
                ("~", r)
            } else {
                ("=", comp)
            };
            let Some(rv) = version_parts(ver) else {
                return Err(invalid(
                    pkg_path,
                    format!("unsupported typesVersions range: {range}"),
                ));
            };
            let ord = cmp_versions(&v, &rv);
            let hit = match op {
                ">=" => ord != Ordering::Less,
                "<=" => ord != Ordering::Greater,
                ">" => ord == Ordering::Greater,
                "<" => ord == Ordering::Less,
                "=" => prefix_eq(&v, &rv),
                "^" => {
                    ord != Ordering::Less
                        && if rv.first().copied().unwrap_or(0) > 0 {
                            v.first().copied().unwrap_or(0) == rv[0]
                        } else if rv.get(1).copied().unwrap_or(0) > 0 {
                            v.first().copied().unwrap_or(0) == 0
                                && v.get(1).copied().unwrap_or(0) == rv[1]
                        } else {
                            prefix_eq(&v, &rv)
                        }
                }
                "~" => {
                    ord != Ordering::Less
                        && if rv.len() >= 2 {
                            prefix_eq(&v, &rv[..2])
                        } else {
                            v.first().copied().unwrap_or(0) == rv[0]
                        }
                }
                _ => false,
            };
            if !hit {
                all = false;
                break;
            }
        }
        if all {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Select the first `typesVersions` range map that matches `ts_version`.
fn select_types_versions<'a>(
    tv: &'a Json,
    ts_version: &str,
    pkg_path: &Path,
) -> Result<Option<&'a Json>, ResolveError> {
    let Json::Object(map) = tv else {
        return Err(invalid(pkg_path, "typesVersions must be an object"));
    };
    for (range, mapping) in map {
        if range_matches(range, ts_version, pkg_path)? {
            if !mapping.is_object() {
                return Err(invalid(
                    pkg_path,
                    format!("typesVersions[{range}] must be an object"),
                ));
            }
            return Ok(Some(mapping));
        }
    }
    Ok(None)
}

/// Apply one selected `typesVersions` map to `subpath`. Targets are arrays
/// (a bare string is accepted as a one-element list); the first existing
/// declaration file wins.
fn types_versions_target(
    mapping: &Json,
    subpath: &str,
    pkg_dir: &Path,
    pkg_path: &Path,
) -> Result<Option<PathBuf>, ResolveError> {
    let Json::Object(map) = mapping else {
        return Err(invalid(pkg_path, "typesVersions entry must be an object"));
    };
    let mut chosen: Option<(&Json, Option<String>)> = None;
    if let Some(v) = map.get(subpath) {
        chosen = Some((v, None));
    } else {
        let mut best: Option<(usize, &String, &Json)> = None;
        for (k, v) in map {
            if let Some(star) = k.find('*') {
                let (pre, post) = (&k[..star], &k[star + 1..]);
                if subpath.starts_with(pre)
                    && subpath.ends_with(post)
                    && subpath.len() >= pre.len() + post.len()
                    && best.map(|(bl, _, _)| pre.len() > bl).unwrap_or(true)
                {
                    best = Some((pre.len(), k, v));
                }
            }
        }
        if let Some((_, k, v)) = best {
            let star = k.find('*').unwrap();
            let (pre, post) = (&k[..star], &k[star + 1..]);
            let cap = &subpath[pre.len()..subpath.len() - post.len()];
            chosen = Some((v, Some(cap.to_string())));
        }
    }
    let Some((targets, cap)) = chosen else {
        return Ok(None);
    };
    let target_list: Vec<&str> = match targets {
        Json::String(s) => vec![s.as_str()],
        Json::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(invalid(pkg_path, "typesVersions targets must be strings"));
                };
                out.push(s);
            }
            out
        }
        _ => {
            return Err(invalid(
                pkg_path,
                "typesVersions target must be string or array",
            ));
        }
    };
    for t in target_list {
        let t = match &cap {
            Some(c) => t.replace('*', c),
            None => t.to_string(),
        };
        let base = safe_join(pkg_dir, &t, pkg_path)?;
        if let Some(p) = probe_types_file(&base) {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

fn read_package_json(pj_path: &Path) -> Result<Option<Json>, ResolveError> {
    let Some(v) = read_json(pj_path) else {
        return Err(invalid(pj_path, "unparsable package.json"));
    };
    Ok(Some(v))
}

fn discover_in_types_package(
    dir: &Path,
    subpath: &str,
    ts_version: &str,
) -> Result<Option<PathBuf>, ResolveError> {
    let pj = dir.join("package.json");
    if is_file(&pj) {
        let v = read_package_json(&pj)?.unwrap();
        if let Some(tv) = v.get("typesVersions")
            && let Some(mapping) = select_types_versions(tv, ts_version, &pj)?
            && let Some(p) = types_versions_target(mapping, subpath, dir, &pj)?
        {
            return Ok(Some(p));
        }
        if subpath.is_empty() {
            for field in ["types", "typings"] {
                if let Some(t) = v.get(field).and_then(|x| x.as_str()) {
                    let p = safe_join(dir, t, &pj)?;
                    if is_file(&p) {
                        return Ok(Some(p));
                    }
                }
            }
        }
    }
    if subpath.is_empty() {
        if let Some(p) = probe_types_file(dir) {
            return Ok(Some(p));
        }
        for name in ["index.d.ts", "index.d.mts", "index.d.cts"] {
            let p = dir.join(name);
            if is_file(&p) {
                return Ok(Some(p));
            }
        }
    } else {
        let base = dir.join(subpath);
        if let Some(p) = probe_types_file(&base) {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// Walk enclosing `node_modules` directories for `@types/<name>`.
fn discover_at_types(
    pkg_dir: &Path,
    name: &str,
    subpath: &str,
    ts_version: &str,
) -> Result<Option<PathBuf>, ResolveError> {
    let types_name = match name.strip_prefix('@') {
        Some(rest) => match rest.split_once('/') {
            Some((scope, pkg)) => format!("{scope}__{pkg}"),
            None => rest.to_string(),
        },
        None => name.to_string(),
    };
    let mut dir = Some(pkg_dir);
    while let Some(d) = dir {
        let cand = if d.file_name().map(|n| n == "node_modules").unwrap_or(false) {
            d.join("@types").join(&types_name)
        } else {
            d.join("node_modules").join("@types").join(&types_name)
        };
        if cand.is_dir()
            && let Some(p) = discover_in_types_package(&cand, subpath, ts_version)?
        {
            return Ok(Some(p));
        }
        dir = d.parent();
    }
    Ok(None)
}

/// Discover declaration files for a resolved package entry, using the
/// package-relative `subpath` (`""` for the root entry), resolution `mode`,
/// custom conditions, and the TypeScript version used for `typesVersions`.
///
/// Returns `Ok(None)` when no declaration exists; malformed metadata is an
/// explicit `ResolveError::InvalidConfig`.
pub fn discover_types_with_version(
    r: &Resolved,
    subpath: &str,
    mode: Mode,
    custom_conditions: &[&str],
    ts_version: &str,
) -> Result<Option<PathBuf>, ResolveError> {
    if r.format == Format::Json {
        return Ok(None);
    }
    let Some(pj_path) = r.package_json.clone() else {
        return Ok(None);
    };
    let Some(pkg_dir) = pj_path.parent().map(Path::to_path_buf) else {
        return Ok(None);
    };
    let v = read_package_json(&pj_path)?.unwrap();

    if let Some(tv) = v.get("typesVersions")
        && let Some(mapping) = select_types_versions(tv, ts_version, &pj_path)?
        && let Some(p) = types_versions_target(mapping, subpath, &pkg_dir, &pj_path)?
    {
        return Ok(Some(p));
    }

    if subpath.is_empty() {
        for field in ["types", "typings"] {
            if let Some(val) = v.get(field)
                && !val.is_null()
            {
                let Some(t) = val.as_str() else {
                    return Err(invalid(&pj_path, format!("{field} field must be a string")));
                };
                let p = safe_join(&pkg_dir, t, &pj_path)?;
                if is_file(&p) {
                    return Ok(Some(p));
                }
            }
        }
    }

    if let Some(exports) = v.get("exports")
        && let Some((target, capture)) = exports_subpath_value(exports, subpath)
    {
        let mut conditions = vec!["types".to_string()];
        conditions.extend(active_conditions(mode, custom_conditions));
        if let Some(t) = find_types_target(
            target,
            &conditions,
            capture.as_deref(),
            &pj_path,
            ts_version,
        )? {
            let p = safe_join(&pkg_dir, &t, &pj_path)?;
            if is_file(&p) {
                return Ok(Some(p));
            }
        }
    }

    if let Some(p) = sibling_declaration(&r.path) {
        return Ok(Some(p));
    }

    let is_at_types_pkg = pkg_dir
        .ancestors()
        .any(|a| a.file_name().map(|n| n == "@types").unwrap_or(false));
    if !is_at_types_pkg {
        let name = v
            .get("name")
            .and_then(|n| n.as_str())
            .map(str::to_string)
            .or_else(|| {
                pkg_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            });
        if let Some(name) = name
            && let Some(p) = discover_at_types(&pkg_dir, &name, subpath, ts_version)?
        {
            return Ok(Some(p));
        }
    }

    if subpath.is_empty() {
        for name in ["index.d.ts", "index.d.mts", "index.d.cts"] {
            let p = pkg_dir.join(name);
            if is_file(&p) {
                return Ok(Some(p));
            }
        }
    }
    Ok(None)
}

/// Discover types for a root entry using the default TypeScript version and
/// `Import` conditions.
pub fn discover_types_for(
    r: &Resolved,
    subpath: &str,
    mode: Mode,
    custom_conditions: &[&str],
) -> Result<Option<PathBuf>, ResolveError> {
    discover_types_with_version(r, subpath, mode, custom_conditions, TYPESCRIPT_VERSION)
}

/// Convenience wrapper used by callers that only have a resolved root entry.
pub fn discover_types(r: &Resolved) -> Option<PathBuf> {
    discover_types_for(r, "", Mode::Import, &[]).ok().flatten()
}

/// Classify types availability for a resolved entry without executing the
/// promotion compile.
pub fn promotion_attempt_for(
    r: &Resolved,
    subpath: &str,
    mode: Mode,
    custom_conditions: &[&str],
    ts_version: &str,
) -> Result<PromotionAttempt, ResolveError> {
    if r.format == Format::Json {
        return Ok(PromotionAttempt::NotPromotable {
            reason: "json module".into(),
        });
    }
    match discover_types_with_version(r, subpath, mode, custom_conditions, ts_version)? {
        Some(types) => Ok(PromotionAttempt::Ready { types }),
        None => Ok(PromotionAttempt::NoTypes),
    }
}

/// Root-entry discovery attempt with the default TypeScript version.
pub fn promotion_attempt(r: &Resolved) -> PromotionAttempt {
    match promotion_attempt_for(r, "", Mode::Import, &[], TYPESCRIPT_VERSION) {
        Ok(a) => a,
        Err(ResolveError::InvalidConfig { path, msg }) => {
            PromotionAttempt::InvalidConfig { path, msg }
        }
        Err(e) => PromotionAttempt::InvalidConfig {
            path: PathBuf::new(),
            msg: e.to_string(),
        },
    }
}

/// Package name from `package.json`, falling back to the package directory.
pub fn package_name(r: &Resolved) -> Option<String> {
    let pj = r.package_json.as_ref()?;
    if let Some(v) = read_json(pj)
        && let Some(n) = v.get("name").and_then(|n| n.as_str())
    {
        return Some(n.to_string());
    }
    pj.parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod types_tests {
    use super::*;
    use crate::resolve;
    use crate::tests::Tree;

    fn ready_path(r: &Resolved) -> Option<PathBuf> {
        match promotion_attempt(r) {
            PromotionAttempt::Ready { types } => Some(types),
            _ => None,
        }
    }

    #[test]
    fn discovers_types_field_and_sibling_and_at_types() {
        let t = Tree::new("types");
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
    }

    #[test]
    fn exports_types_condition_exact_and_nested_by_mode() {
        let t = Tree::new("typedexports");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","type":"module","exports":{
                ".":{"types":"./dist/index.d.ts","import":"./dist/index.mjs","require":"./dist/index.cjs"},
                "./sub":{"import":{"types":"./dist/sub.d.mts","default":"./dist/sub.mjs"},"require":{"types":"./dist/sub.d.cts","default":"./dist/sub.cjs"}}
            }}"#,
        );
        t.w(
            "node_modules/pkg/dist/index.d.ts",
            "export declare const a: number;",
        );
        t.w("node_modules/pkg/dist/index.mjs", "export const a = 1");
        t.w("node_modules/pkg/dist/index.cjs", "module.exports.a = 1");
        t.w(
            "node_modules/pkg/dist/sub.d.mts",
            "export declare const s: number;",
        );
        t.w("node_modules/pkg/dist/sub.mjs", "export const s = 1");
        t.w("node_modules/pkg/dist/sub.d.cts", "module.exports.s = 1;");
        t.w("node_modules/pkg/dist/sub.cjs", "module.exports.s = 1");

        let root = resolve("pkg", &t.from(), Mode::Import, &[]).unwrap();
        assert!(root.path.ends_with("index.mjs"), "{root:?}");
        assert_eq!(
            discover_types(&root),
            Some(t.root.join("node_modules/pkg/dist/index.d.ts"))
        );

        let import_sub = resolve("pkg/sub", &t.from(), Mode::Import, &[]).unwrap();
        assert!(import_sub.path.ends_with("sub.mjs"), "{import_sub:?}");
        assert_eq!(
            discover_types_for(&import_sub, "sub", Mode::Import, &[]).unwrap(),
            Some(t.root.join("node_modules/pkg/dist/sub.d.mts"))
        );
        let require_sub = resolve("pkg/sub", &t.from(), Mode::Require, &[]).unwrap();
        assert!(require_sub.path.ends_with("sub.cjs"), "{require_sub:?}");
        assert_eq!(
            discover_types_for(&require_sub, "sub", Mode::Require, &[]).unwrap(),
            Some(t.root.join("node_modules/pkg/dist/sub.d.cts"))
        );
    }

    #[test]
    fn exports_pattern_types_condition_substitutes_capture() {
        let t = Tree::new("typedpattern");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","exports":{"./features/*":{"types":"./dist/features/*.d.ts","default":"./dist/features/*.js"}}}"#,
        );
        t.w("node_modules/pkg/dist/features/a.js", "module.exports = 1");
        t.w(
            "node_modules/pkg/dist/features/a.d.ts",
            "export declare const a: 1;",
        );
        let r = resolve("pkg/features/a", &t.from(), Mode::Require, &[]).unwrap();
        assert!(r.path.ends_with("a.js"), "{r:?}");
        assert_eq!(
            discover_types_for(&r, "features/a", Mode::Require, &[]).unwrap(),
            Some(t.root.join("node_modules/pkg/dist/features/a.d.ts"))
        );
        // A sibling declaration is used when the exports entry has no types.
        t.w(
            "node_modules/pkg/dist/features/a.d.ts",
            "export declare const a: 1;",
        );
        t.w("node_modules/pkg/dist/features/b.js", "module.exports = 1");
        t.w(
            "node_modules/pkg/dist/features/b.d.ts",
            "export declare const b: 1;",
        );
        let b = resolve("pkg/features/b", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            discover_types_for(&b, "features/b", Mode::Require, &[]).unwrap(),
            Some(t.root.join("node_modules/pkg/dist/features/b.d.ts"))
        );
    }

    #[test]
    fn types_versions_maps_subpaths_and_versions() {
        let t = Tree::new("tv");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js","typesVersions":{
                ">=4.0":{"sub":["ts5/sub.d.ts"],"feat/*":["ts5/feat/*.d.ts"]},
                "*":{"sub":["ts4/sub.d.ts"]}
            }}"#,
        );
        t.w("node_modules/pkg/index.js", "module.exports = 1");
        t.w("node_modules/pkg/sub.js", "module.exports = 2");
        t.w("node_modules/pkg/feat/a.js", "module.exports = 3");
        t.w(
            "node_modules/pkg/ts5/sub.d.ts",
            "export declare const s: 1;",
        );
        t.w(
            "node_modules/pkg/ts5/feat/a.d.ts",
            "export declare const a: 1;",
        );
        t.w(
            "node_modules/pkg/ts4/sub.d.ts",
            "export declare const old: 1;",
        );

        let r = resolve("pkg/sub", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            discover_types_with_version(&r, "sub", Mode::Require, &[], "5.9.0").unwrap(),
            Some(t.root.join("node_modules/pkg/ts5/sub.d.ts"))
        );
        assert_eq!(
            discover_types_with_version(&r, "sub", Mode::Require, &[], "3.9.0").unwrap(),
            Some(t.root.join("node_modules/pkg/ts4/sub.d.ts"))
        );
        let f = resolve("pkg/feat/a", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            discover_types_with_version(&f, "feat/a", Mode::Require, &[], "5.9.0").unwrap(),
            Some(t.root.join("node_modules/pkg/ts5/feat/a.d.ts"))
        );
    }

    #[test]
    fn types_versions_bad_shapes_are_explicit_errors() {
        let t = Tree::new("tvbad");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js","typesVersions":{"*":{"sub":"./../escape.d.ts"}}}"#,
        );
        t.w("node_modules/pkg/index.js", "1");
        t.w("node_modules/pkg/sub.js", "1");
        let r = resolve("pkg/sub", &t.from(), Mode::Require, &[]).unwrap();
        let e = discover_types_for(&r, "sub", Mode::Require, &[]).unwrap_err();
        assert!(matches!(e, ResolveError::InvalidConfig { .. }), "{e:?}");
        assert!(e.to_string().contains("escapes package root"), "{e}");

        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js","typesVersions":{"~banana":{"sub":["x.d.ts"]}}}"#,
        );
        let e = discover_types_for(&r, "sub", Mode::Require, &[]).unwrap_err();
        assert!(matches!(e, ResolveError::InvalidConfig { .. }), "{e:?}");
        assert!(
            e.to_string().contains("unsupported typesVersions range"),
            "{e}"
        );
    }

    #[test]
    fn at_types_walks_node_modules_and_handles_scoped_names() {
        let t = Tree::new("attypeswalk");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js"}"#,
        );
        t.w("node_modules/pkg/index.js", "1");
        t.w(
            "node_modules/@types/pkg/package.json",
            r#"{"name":"@types/pkg","types":"types/index.d.ts"}"#,
        );
        t.w(
            "node_modules/@types/pkg/types/index.d.ts",
            "declare const x: 1;",
        );
        let r = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            ready_path(&r),
            Some(t.root.join("node_modules/@types/pkg/types/index.d.ts"))
        );

        // A typesVersions map inside the @types package applies too.
        t.w(
            "node_modules/@scope/pkg2/package.json",
            r#"{"name":"@scope/pkg2","main":"index.js"}"#,
        );
        t.w("node_modules/@scope/pkg2/index.js", "1");
        t.w("node_modules/@scope/pkg2/sub.js", "1");
        t.w(
            "node_modules/@types/scope__pkg2/package.json",
            r#"{"name":"@types/scope__pkg2","typesVersions":{"*":{"sub":["ts/sub.d.ts"]}}}"#,
        );
        t.w(
            "node_modules/@types/scope__pkg2/ts/sub.d.ts",
            "export declare const x: 1;",
        );
        t.w(
            "node_modules/@types/scope__pkg2/index.d.ts",
            "declare const y: 1;",
        );
        let r2 = resolve("@scope/pkg2", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            ready_path(&r2),
            Some(t.root.join("node_modules/@types/scope__pkg2/index.d.ts"))
        );
        let r3 = resolve("@scope/pkg2/sub", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            discover_types_for(&r3, "sub", Mode::Require, &[]).unwrap(),
            Some(t.root.join("node_modules/@types/scope__pkg2/ts/sub.d.ts"))
        );
        // Scoped @types lookup also works with a nested packages layout.
        t.w(
            "app/node_modules/pkg3/package.json",
            r#"{"name":"pkg3","main":"main.js"}"#,
        );
        t.w("app/node_modules/pkg3/main.js", "1");
        t.w(
            "app/node_modules/@types/pkg3/index.d.ts",
            "declare const w: 1;",
        );
        let from = t.root.join("app/src/main.ts");
        jstd_mk(&from);
        let r4 = resolve("pkg3", &from, Mode::Require, &[]).unwrap();
        assert_eq!(
            ready_path(&r4),
            Some(t.root.join("app/node_modules/@types/pkg3/index.d.ts"))
        );
    }

    fn jstd_mk(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "export {}").unwrap();
    }

    #[test]
    fn exports_versioned_types_condition_uses_range() {
        let t = Tree::new("typedversion");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","exports":{".":{"types@>=5.0":"./dist/new.d.ts","types":"./dist/old.d.ts","default":"./dist/index.js"}}}"#,
        );
        t.w("node_modules/pkg/dist/index.js", "module.exports = 1;");
        t.w(
            "node_modules/pkg/dist/new.d.ts",
            "export declare const v: 5;",
        );
        t.w(
            "node_modules/pkg/dist/old.d.ts",
            "export declare const v: 4;",
        );
        let r = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            discover_types_with_version(&r, "", Mode::Require, &[], "5.9.0").unwrap(),
            Some(t.root.join("node_modules/pkg/dist/new.d.ts"))
        );
        assert_eq!(
            discover_types_with_version(&r, "", Mode::Require, &[], "4.9.0").unwrap(),
            Some(t.root.join("node_modules/pkg/dist/old.d.ts"))
        );
    }

    #[test]
    fn declaration_sibling_extensions() {
        let t = Tree::new("decl_ext");
        t.w(
            "node_modules/m/package.json",
            r#"{"name":"m","type":"module","main":"dist/index.mjs"}"#,
        );
        t.w("node_modules/m/dist/index.mjs", "export const x = 1;");
        t.w(
            "node_modules/m/dist/index.d.mts",
            "export declare const x: 1;",
        );
        let r = resolve("m", &t.from(), Mode::Import, &[]).unwrap();
        assert_eq!(
            ready_path(&r),
            Some(t.root.join("node_modules/m/dist/index.d.mts"))
        );

        t.w(
            "node_modules/c/package.json",
            r#"{"name":"c","main":"dist/index.cjs"}"#,
        );
        t.w("node_modules/c/dist/index.cjs", "module.exports = 1;");
        t.w(
            "node_modules/c/dist/index.d.cts",
            "export declare const y: 1;",
        );
        let r = resolve("c", &t.from(), Mode::Require, &[]).unwrap();
        assert_eq!(
            ready_path(&r),
            Some(t.root.join("node_modules/c/dist/index.d.cts"))
        );
    }

    #[test]
    fn types_field_escaping_root_is_an_explicit_error() {
        let t = Tree::new("typesescape");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js","types":"../outside.d.ts"}"#,
        );
        t.w("node_modules/pkg/index.js", "1");
        let r = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap();
        let e = discover_types_for(&r, "", Mode::Require, &[]).unwrap_err();
        assert!(matches!(e, ResolveError::InvalidConfig { .. }), "{e:?}");
        let a = promotion_attempt(&r);
        assert!(matches!(a, PromotionAttempt::InvalidConfig { .. }), "{a:?}");
    }
}
