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
use anagama_syntax::{SyntaxModule, TyExpr};
use serde_json::Value as Json;
use std::cmp::Ordering;
use std::collections::BTreeMap;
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

/// A function signature extracted from an external `.d.ts` file.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalFunction {
    pub params: Vec<TyExpr>,
    pub ret: TyExpr,
}

/// Supported declaration surface of a `.d.ts` file. Declarations that use
/// unsupported type shapes are recorded in `skipped` rather than guessed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExternalTypes {
    pub functions: BTreeMap<String, ExternalFunction>,
    pub skipped: Vec<(String, String)>,
}

/// Record of which parsed module functions received external types.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AppliedExternalTypes {
    pub functions: Vec<String>,
    pub skipped: Vec<(String, String)>,
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn strip_ts_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn depth_delta(c: char, prev: char, depth: &mut i32) {
    match c {
        '(' | '[' | '{' | '<' => *depth += 1,
        ')' | ']' | '}' => *depth -= 1,
        '>' if prev != '=' && *depth > 0 => *depth -= 1,
        _ => {}
    }
}

fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == sep && depth == 0 {
            out.push(cur.trim().to_string());
            cur.clear();
            i += 1;
            continue;
        }
        let prev = if i == 0 { '\0' } else { chars[i - 1] };
        depth_delta(c, prev, &mut depth);
        cur.push(c);
        i += 1;
    }
    out.push(cur.trim().to_string());
    out
}

fn find_top_level_colon(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut prev = '\0';
    for (i, c) in s.char_indices() {
        if c == ':' && depth == 0 {
            return Some(i);
        }
        depth_delta(c, prev, &mut depth);
        prev = c;
    }
    None
}

fn split_top_level_arrow(s: &str) -> Option<(&str, &str)> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut depth = 0i32;
    let mut i = 0;
    while i + 1 < chars.len() {
        let c = chars[i].1;
        if depth == 0 && c == '=' && chars[i + 1].1 == '>' {
            let at = chars[i].0;
            return Some((&s[..at], &s[at + 2..]));
        }
        let prev = if i == 0 { '\0' } else { chars[i - 1].1 };
        depth_delta(c, prev, &mut depth);
        i += 1;
    }
    None
}

fn strip_outer_parens(mut s: &str) -> &str {
    for _ in 0..512 {
        let t = s.trim();
        if !(t.starts_with('(') && t.ends_with(')')) {
            return t;
        }
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        let mut closes_early = false;
        for (i, c) in t.char_indices() {
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < t.len() {
                        closes_early = true;
                        break;
                    }
                }
                _ => {}
            }
        }
        if closes_early {
            return t;
        }
        s = &t[1..t.len() - 1];
    }
    s.trim()
}

fn call_sig_return(part: &str) -> Option<String> {
    let p = part.trim();
    let p = p.strip_prefix("abstract").map(str::trim_start).unwrap_or(p);
    let p = p.strip_prefix("new").map(str::trim_start).unwrap_or(p);
    if !(p.starts_with('(') || p.starts_with('<')) {
        return None;
    }
    let mut depth = 0i32;
    let mut close = None;
    for (i, c) in p.char_indices() {
        match c {
            '(' | '<' => depth += 1,
            ')' | '>' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    p[close + 1..]
        .trim_start()
        .strip_prefix(':')
        .map(|r| r.to_string())
}

const MAX_TYPE_DEPTH: usize = 128;

fn parse_ts_type(raw: &str) -> Result<TyExpr, String> {
    parse_ts_type_depth(raw, 0)
}

fn parse_ts_type_depth(raw: &str, depth: usize) -> Result<TyExpr, String> {
    if depth >= MAX_TYPE_DEPTH {
        return Err("unsupported type: nesting too deep".into());
    }
    let s = strip_outer_parens(raw.trim());
    if s.is_empty() {
        return Err("unsupported type: empty".into());
    }
    if let Some((_, ret)) = split_top_level_arrow(s) {
        return Ok(TyExpr::Fn(Box::new(parse_ts_type_depth(ret, depth + 1)?)));
    }
    let parts = split_top_level(s, '|');
    if parts.len() > 1 {
        let mut ts = Vec::with_capacity(parts.len());
        for p in parts {
            ts.push(parse_ts_type_depth(&p, depth + 1)?);
        }
        return Ok(TyExpr::Union(ts));
    }
    if let Some(inner) = s.strip_prefix("readonly ").map(str::trim) {
        return parse_ts_type_depth(inner, depth + 1);
    }
    if let Some(inner) = s.strip_suffix("[]") {
        return Ok(TyExpr::Arr(Box::new(parse_ts_type_depth(
            inner,
            depth + 1,
        )?)));
    }
    if let Some(inner) = s
        .strip_prefix("Array<")
        .or_else(|| s.strip_prefix("ReadonlyArray<"))
        .and_then(|x| x.strip_suffix('>'))
    {
        return Ok(TyExpr::Arr(Box::new(parse_ts_type_depth(
            inner,
            depth + 1,
        )?)));
    }
    if s.starts_with('{') && s.ends_with('}') {
        let inner = &s[1..s.len() - 1];
        let mut members: Vec<String> = Vec::new();
        for part in split_top_level(inner, ';') {
            for f in split_top_level(&part, ',') {
                let f = f.trim();
                if !f.is_empty() {
                    members.push(f.to_string());
                }
            }
        }
        if members.len() == 1
            && let Some(ret) = call_sig_return(&members[0])
        {
            return Ok(TyExpr::Fn(Box::new(parse_ts_type_depth(
                ret.trim(),
                depth + 1,
            )?)));
        }
        let mut fields = Vec::new();
        for f in members {
            if call_sig_return(&f).is_some() {
                return Err(format!("unsupported type: {s}"));
            }
            let Some((name, ty)) = find_top_level_colon(&f).map(|i| (&f[..i], &f[i + 1..])) else {
                return Err(format!("unsupported type: {s}"));
            };
            let name = name.trim().trim_end_matches('?').trim().to_string();
            if name.is_empty() {
                return Err(format!("unsupported type: {s}"));
            }
            fields.push((name, parse_ts_type_depth(ty, depth + 1)?));
        }
        return Ok(TyExpr::Obj(fields));
    }
    if (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
        || (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
    {
        return Ok(TyExpr::Literal(s[1..s.len() - 1].to_string()));
    }
    match s {
        "number" => Ok(TyExpr::Num),
        "string" => Ok(TyExpr::Str),
        "boolean" | "bool" => Ok(TyExpr::Bool),
        "void" => Ok(TyExpr::Void),
        "any" | "unknown" => Ok(TyExpr::Any),
        "null" => Ok(TyExpr::Named("null".into())),
        "undefined" => Ok(TyExpr::Named("undefined".into())),
        _ => Err(format!("unsupported type: {s}")),
    }
}

fn parse_signature(params_str: &str, ret_str: &str) -> Result<ExternalFunction, String> {
    let mut params = Vec::new();
    for part in split_top_level(params_str, ',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some(colon) = find_top_level_colon(part) else {
            return Err("malformed declaration: parameter missing type".into());
        };
        let name = part[..colon].trim().trim_start_matches("...");
        if name.is_empty() {
            return Err("malformed declaration: parameter missing name".into());
        }
        if part[colon + 1..].trim().is_empty() {
            return Err("malformed declaration: parameter missing type".into());
        }
        params.push(parse_ts_type(&part[colon + 1..])?);
    }
    if ret_str.trim().is_empty() {
        return Err("malformed declaration: missing return type".into());
    }
    let ret = parse_ts_type(ret_str)?;
    Ok(ExternalFunction { params, ret })
}

fn parse_after_function(
    chars: &[char],
    mut i: usize,
    out: &mut ExternalTypes,
) -> Result<usize, String> {
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let name_start = i;
    while i < chars.len() && is_ident_continue(chars[i]) {
        i += 1;
    }
    if name_start == i {
        return Ok(i);
    }
    let name: String = chars[name_start..i].iter().collect();
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if i < chars.len() && chars[i] == '<' {
        out.skipped
            .push((name, "unsupported type: generic function".into()));
        return Ok(i);
    }
    if i >= chars.len() || chars[i] != '(' {
        return Ok(i);
    }
    let mut depth = 0i32;
    let params_start = i + 1;
    let mut params_end = None;
    while i < chars.len() {
        match chars[i] {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    params_end = Some(i);
                    i += 1;
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let Some(params_end) = params_end else {
        return Err(format!(
            "malformed declaration: unterminated parameter list for {name}"
        ));
    };
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if i >= chars.len() || chars[i] != ':' {
        return Err(format!(
            "malformed declaration: missing return type for {name}"
        ));
    }
    i += 1;
    let ret_start = i;
    let mut depth = 0i32;
    while i < chars.len() {
        let c = chars[i];
        if c == ';' && depth == 0 {
            break;
        }
        let prev = if i == 0 { '\0' } else { chars[i - 1] };
        depth_delta(c, prev, &mut depth);
        i += 1;
    }
    let ret: String = chars[ret_start..i].iter().collect();
    let params: String = chars[params_start..params_end].iter().collect();
    match parse_signature(&params, &ret) {
        Ok(f) => {
            out.functions.insert(name, f);
        }
        Err(e) if e.starts_with("malformed declaration") => return Err(e),
        Err(e) => out.skipped.push((name, e)),
    }
    Ok(i)
}

/// Parse the supported subset of a `.d.ts` declaration file: named
/// `declare function`/`export declare function` signatures whose parameters
/// and return types map onto the sealed `TyExpr` surface. Unsupported type
/// shapes are reported in `skipped`; malformed declaration syntax is an
/// explicit error.
pub fn parse_declarations(text: &str) -> Result<ExternalTypes, String> {
    let clean = strip_ts_comments(text);
    let chars: Vec<char> = clean.chars().collect();
    let mut out = ExternalTypes::default();
    let mut i = 0;
    while i < chars.len() {
        if is_ident_start(chars[i]) {
            let start = i;
            while i < chars.len() && is_ident_continue(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word == "function" {
                i = parse_after_function(&chars, i, &mut out)?;
            }
            continue;
        }
        i += 1;
    }
    Ok(out)
}

/// Apply external `.d.ts` declarations to untyped functions in `module`.
/// Only functions with a matching declaration name and arity are filled, and
/// only missing parameter/return annotations are supplied; existing syntax
/// annotations always win.
pub fn apply_external_types(
    module: &mut SyntaxModule,
    types_path: &Path,
) -> Result<AppliedExternalTypes, String> {
    let text = crate::read_text_limited(types_path, crate::MAX_SOURCE_BYTES).map_err(|e| {
        format!(
            "unreadable external declarations {}: {e}",
            types_path.display()
        )
    })?;
    let parsed = parse_declarations(&text)?;
    let mut applied = AppliedExternalTypes {
        functions: Vec::new(),
        skipped: parsed.skipped.clone(),
    };
    for f in &mut module.functions {
        let needs_types = f.params.iter().any(|(_, t)| t.is_none()) || f.ret.is_none();
        if !needs_types {
            continue;
        }
        let Some(decl) = parsed.functions.get(&f.name) else {
            continue;
        };
        if decl.params.len() != f.params.len() {
            applied.skipped.push((
                f.name.clone(),
                format!(
                    "arity mismatch: declaration has {} params, function has {}",
                    decl.params.len(),
                    f.params.len()
                ),
            ));
            continue;
        }
        for ((_, pty), dty) in f.params.iter_mut().zip(decl.params.iter()) {
            if pty.is_none() {
                *pty = Some(dty.clone());
            }
        }
        if f.ret.is_none() {
            f.ret = Some(decl.ret.clone());
        }
        applied.functions.push(f.name.clone());
    }
    Ok(applied)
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

    #[test]
    fn parse_declarations_supports_supported_shapes_and_skips_unsupported() {
        let dts = r#"
// leading comment
export declare function dbl(x: number): number;
declare function join(a: string, b?: string): string;
export declare function list(xs: number[], o: { a: number; b: string }): string | number;
export declare function later(p: Promise<number>): number;
export declare function generic<T>(x: T): T;
"#;
        let parsed = parse_declarations(dts).unwrap();
        assert_eq!(parsed.functions["dbl"].params, vec![TyExpr::Num]);
        assert_eq!(parsed.functions["dbl"].ret, TyExpr::Num);
        assert_eq!(
            parsed.functions["join"].params,
            vec![TyExpr::Str, TyExpr::Str]
        );
        let list = &parsed.functions["list"];
        assert_eq!(list.params[0], TyExpr::Arr(Box::new(TyExpr::Num)));
        assert!(matches!(&list.params[1], TyExpr::Obj(fields) if fields.len() == 2));
        assert!(matches!(&list.ret, TyExpr::Union(ts) if ts.len() == 2));
        assert!(!parsed.functions.contains_key("later"));
        assert!(!parsed.functions.contains_key("generic"));
        let skipped: Vec<&str> = parsed.skipped.iter().map(|(n, _)| n.as_str()).collect();
        assert!(skipped.contains(&"later"), "{skipped:?}");
        assert!(skipped.contains(&"generic"), "{skipped:?}");
    }

    #[test]
    fn parse_declarations_function_types() {
        let dts = r#"
declare function use(cb: (x: number) => number): number;
declare function maybe(cb: ((x: number) => number) | null): void;
declare function callable(cb: { (v: number): string }): number;
declare function make(K: new (n: number) => number): number;
"#;
        let parsed = parse_declarations(dts).unwrap();
        let fn_num = TyExpr::Fn(Box::new(TyExpr::Num));
        assert_eq!(parsed.functions["use"].params, vec![fn_num.clone()]);
        assert_eq!(parsed.functions["use"].ret, TyExpr::Num);
        assert_eq!(
            parsed.functions["maybe"].params,
            vec![TyExpr::Union(vec![
                fn_num.clone(),
                TyExpr::Named("null".into())
            ])]
        );
        assert_eq!(
            parsed.functions["callable"].params,
            vec![TyExpr::Fn(Box::new(TyExpr::Str))]
        );
        assert_eq!(parsed.functions["make"].params, vec![fn_num]);
    }

    #[test]
    fn parse_declarations_malformed_shapes_are_explicit() {
        let missing_ret = parse_declarations("declare function f(x: number);").unwrap_err();
        assert!(
            missing_ret.contains("malformed declaration"),
            "{missing_ret}"
        );
        let unterminated = parse_declarations("declare function f(x: number: number;").unwrap_err();
        assert!(
            unterminated.contains("malformed declaration"),
            "{unterminated}"
        );
    }

    #[test]
    fn apply_external_types_fills_missing_and_keeps_existing() {
        let t = Tree::new("applytypes");
        t.w(
            "types.d.ts",
            "declare function dbl(x: number): number;\ndeclare function keep(x: string): string;\n",
        );
        let src =
            "function dbl(x) { return x * 2; }\nfunction keep(x: string): string { return x; }\n";
        let mut outcome = anagama_syntax::parse_source(src);
        let applied =
            apply_external_types(&mut outcome.module, &t.root.join("types.d.ts")).unwrap();
        assert_eq!(applied.functions, vec!["dbl"]);
        let dbl = outcome
            .module
            .functions
            .iter()
            .find(|f| f.name == "dbl")
            .unwrap();
        assert_eq!(dbl.params[0].1, Some(TyExpr::Num));
        assert_eq!(dbl.ret, Some(TyExpr::Num));
        let keep = outcome
            .module
            .functions
            .iter()
            .find(|f| f.name == "keep")
            .unwrap();
        assert_eq!(keep.params[0].1, Some(TyExpr::Str));

        let arity = Tree::new("applyarity");
        arity.w(
            "types.d.ts",
            "declare function dbl(x: number, y: number): number;\n",
        );
        let mut outcome2 = anagama_syntax::parse_source("function dbl(x) { return x; }\n");
        let applied2 =
            apply_external_types(&mut outcome2.module, &arity.root.join("types.d.ts")).unwrap();
        assert!(applied2.functions.is_empty());
        assert_eq!(applied2.skipped.len(), 1);
        assert!(applied2.skipped[0].1.contains("arity mismatch"));
    }

    #[test]
    fn declaration_type_nesting_is_bounded() {
        let deep_arr = format!(
            "declare function f(x: number{}): number;\n",
            "[]".repeat(500)
        );
        let parsed = parse_declarations(&deep_arr).unwrap();
        assert!(parsed.functions.is_empty());
        assert!(
            parsed
                .skipped
                .iter()
                .any(|(_, why)| why.contains("nesting too deep")),
            "{:?}",
            parsed.skipped
        );
        let deep_parens = format!(
            "declare function g(x: {}number{}): number;\n",
            "(".repeat(5_000),
            ")".repeat(5_000)
        );
        let parsed = parse_declarations(&deep_parens).unwrap();
        assert!(parsed.functions.is_empty());
    }
}
