//! D->S promotion pipeline, decision recording and package classification
//! (ADR-51, Q8).
//!
//! Promotion is compile-only: the resolved entry is parsed, seal-classified
//! and lowered through the sealed pipeline. Nothing in the package is
//! executed. Every route ends with a coded `DecisionCode`; `S`/`G` routes are
//! promotions, everything else stays on the dynamic rung with a reason.
//! Reports sanitize untrusted fields (package names, specifiers, paths,
//! reasons) so a hostile package.json cannot forge extra output lines.

use crate::types::{
    PromotionAttempt, TYPESCRIPT_VERSION, apply_external_types, package_name, promotion_attempt_for,
};
use crate::{Mode, Resolved, resolve, split_package_spec};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

/// Ladder class used in coverage reports. `S`/`G` are promoted rungs, `D`
/// stays dynamic, `X` is reserved for exotic (FFI) modules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Class {
    Sealed,
    Guarded,
    Dynamic,
    Exotic,
}

impl Class {
    pub fn label(&self) -> &'static str {
        match self {
            Class::Sealed => "S",
            Class::Guarded => "G",
            Class::Dynamic => "D",
            Class::Exotic => "X",
        }
    }

    /// Higher is more promoted. The ratchet only climbs.
    pub fn rank(&self) -> u8 {
        match self {
            Class::Sealed => 3,
            Class::Guarded => 2,
            Class::Dynamic => 1,
            Class::Exotic => 0,
        }
    }
}

/// Coded reasons a route is not promoted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum StayCode {
    NoTypes,
    JsonModule,
    UnreadableEntry,
    ParseError,
    DynamicFunctions,
    LoweringFailed,
    InvalidTypesConfig,
}

impl StayCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            StayCode::NoTypes => "no-types",
            StayCode::JsonModule => "json-module",
            StayCode::UnreadableEntry => "unreadable-entry",
            StayCode::ParseError => "parse-error",
            StayCode::DynamicFunctions => "dynamic-functions",
            StayCode::LoweringFailed => "lowering-failed",
            StayCode::InvalidTypesConfig => "invalid-types-config",
        }
    }
}

/// Recorded outcome for one route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DecisionCode {
    PromotedS,
    PromotedG,
    NotPromotable(StayCode),
    StayDynamic(StayCode),
    Unresolved,
}

impl DecisionCode {
    pub fn as_str(&self) -> String {
        match self {
            DecisionCode::PromotedS => "promoted:S".into(),
            DecisionCode::PromotedG => "promoted:G".into(),
            DecisionCode::NotPromotable(c) => format!("not-promotable:{}", c.as_str()),
            DecisionCode::StayDynamic(c) => format!("stay-dynamic:{}", c.as_str()),
            DecisionCode::Unresolved => "unresolved".into(),
        }
    }

    pub fn class(&self) -> Class {
        match self {
            DecisionCode::PromotedS => Class::Sealed,
            DecisionCode::PromotedG => Class::Guarded,
            _ => Class::Dynamic,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PromotionOutcome {
    /// Entry compiled through the sealed pipeline. `class` is `S` when every
    /// placement is sealed and `G` when any placement needs a synthesized guard.
    Promoted {
        types: PathBuf,
        sealed_fns: usize,
        class: Class,
    },
    /// Attempt failed; package stays at its current rung.
    StayDynamic { code: StayCode, reason: String },
    /// Module format cannot be promoted (JSON).
    NotPromotable { code: StayCode, reason: String },
}

impl PromotionOutcome {
    pub fn code(&self) -> DecisionCode {
        match self {
            PromotionOutcome::Promoted {
                class: Class::Guarded,
                ..
            } => DecisionCode::PromotedG,
            PromotionOutcome::Promoted { .. } => DecisionCode::PromotedS,
            PromotionOutcome::StayDynamic { code, .. } => DecisionCode::StayDynamic(*code),
            PromotionOutcome::NotPromotable { code, .. } => DecisionCode::NotPromotable(*code),
        }
    }
}

/// Execute a promotion attempt for a resolved entry with known types.
/// Compile-only: parse, seal-classify, lower when every function is S/G.
pub fn attempt_promotion(r: &Resolved, types: &Path) -> PromotionOutcome {
    let src = match crate::read_text_limited(&r.path, crate::MAX_SOURCE_BYTES) {
        Ok(s) => s,
        Err(e) => {
            return PromotionOutcome::StayDynamic {
                code: StayCode::UnreadableEntry,
                reason: format!("unreadable entry: {e}"),
            };
        }
    };
    let mut outcome = anagama_syntax::parse_source(&src);
    let hard: Vec<&String> = outcome
        .errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .collect();
    if !hard.is_empty() {
        return PromotionOutcome::StayDynamic {
            code: StayCode::ParseError,
            reason: format!("parse: {}", hard[0]),
        };
    }
    let applied = match apply_external_types(&mut outcome.module, types) {
        Ok(a) => a,
        Err(e) => {
            return PromotionOutcome::StayDynamic {
                code: StayCode::InvalidTypesConfig,
                reason: e,
            };
        }
    };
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
        let skipped: Vec<String> = applied
            .skipped
            .iter()
            .map(|(n, why)| format!("{n}: {why}"))
            .collect();
        let suffix = if skipped.is_empty() {
            String::new()
        } else {
            format!("; external declarations skipped [{}]", skipped.join(", "))
        };
        return PromotionOutcome::StayDynamic {
            code: StayCode::DynamicFunctions,
            reason: format!(
                "implicit types in entry (dynamic rung): {}{suffix}",
                dyn_fns.join(",")
            ),
        };
    }
    let class = if placements
        .iter()
        .any(|p| p.rung == anagama_seal::Rung::Guarded)
    {
        Class::Guarded
    } else {
        Class::Sealed
    };
    let resolved_types = anagama_types::from_syntax(&outcome.module, "anagama-npm:promotion");
    match anagama_lower::lower_module(&outcome.module, &resolved_types) {
        Ok(_) => PromotionOutcome::Promoted {
            types: types.to_path_buf(),
            sealed_fns: placements.len(),
            class,
        },
        Err(es) => PromotionOutcome::StayDynamic {
            code: StayCode::LoweringFailed,
            reason: format!("sealed lowering: {}", es.join("; ")),
        },
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoverageEntry {
    pub spec: String,
    /// Package name (from package.json or specifier fallback).
    pub package: Option<String>,
    /// Route into the package; the full specifier for now.
    pub route: String,
    pub resolved: Option<Resolved>,
    pub error: Option<String>,
    pub types: Option<PathBuf>,
    pub promotion: PromotionAttempt,
    /// Executed attempt outcome (Some only when promotion was Ready).
    pub executed: Option<PromotionOutcome>,
    /// Recorded decision for this route.
    pub decision: DecisionCode,
    /// Distance from the requested root (0 for root routes).
    pub depth: usize,
    /// Package that pulled this route in during graph traversal.
    pub via: Option<String>,
    /// Dependency package names declared by this package.
    pub dependencies: Vec<String>,
}

fn decision_for_attempt(
    promotion: &PromotionAttempt,
    executed: &Option<PromotionOutcome>,
) -> DecisionCode {
    match executed {
        Some(outcome) => outcome.code(),
        None => match promotion {
            PromotionAttempt::NoTypes => DecisionCode::StayDynamic(StayCode::NoTypes),
            PromotionAttempt::NotPromotable { .. } => {
                DecisionCode::NotPromotable(StayCode::JsonModule)
            }
            PromotionAttempt::InvalidConfig { .. } => {
                DecisionCode::StayDynamic(StayCode::InvalidTypesConfig)
            }
            PromotionAttempt::Ready { .. } => DecisionCode::StayDynamic(StayCode::LoweringFailed),
        },
    }
}

fn evaluate_route(
    spec: &str,
    from_file: &Path,
    mode: Mode,
    custom_conditions: &[&str],
) -> CoverageEntry {
    match resolve(spec, from_file, mode, custom_conditions) {
        Ok(r) => {
            let (spec_pkg, subpath) = split_package_spec(spec);
            let pkg = package_name(&r).or(Some(spec_pkg));
            match promotion_attempt_for(&r, &subpath, mode, custom_conditions, TYPESCRIPT_VERSION) {
                Ok(promotion) => {
                    let types = match &promotion {
                        PromotionAttempt::Ready { types } => Some(types.clone()),
                        _ => None,
                    };
                    let executed = types.as_ref().map(|tp| attempt_promotion(&r, tp));
                    let decision = decision_for_attempt(&promotion, &executed);
                    CoverageEntry {
                        spec: spec.to_string(),
                        package: pkg,
                        route: spec.to_string(),
                        resolved: Some(r),
                        error: None,
                        types,
                        promotion,
                        executed,
                        decision,
                        depth: 0,
                        via: None,
                        dependencies: Vec::new(),
                    }
                }
                Err(e) => {
                    let path = match &e {
                        crate::ResolveError::InvalidConfig { path, .. } => path.clone(),
                        _ => r.path.clone(),
                    };
                    let msg = e.to_string();
                    CoverageEntry {
                        spec: spec.to_string(),
                        package: pkg,
                        route: spec.to_string(),
                        resolved: Some(r),
                        error: Some(msg.clone()),
                        types: None,
                        promotion: PromotionAttempt::InvalidConfig { path, msg },
                        executed: None,
                        decision: DecisionCode::StayDynamic(StayCode::InvalidTypesConfig),
                        depth: 0,
                        via: None,
                        dependencies: Vec::new(),
                    }
                }
            }
        }
        Err(e) => CoverageEntry {
            spec: spec.to_string(),
            package: None,
            route: spec.to_string(),
            resolved: None,
            error: Some(e.to_string()),
            types: None,
            promotion: PromotionAttempt::NoTypes,
            executed: None,
            decision: DecisionCode::Unresolved,
            depth: 0,
            via: None,
            dependencies: Vec::new(),
        },
    }
}

/// Resolve a list of specifiers, discover types per route/subpath, execute
/// promotion attempts and record a coded decision for each route.
pub fn coverage_report(
    specs: &[&str],
    from_file: &Path,
    mode: Mode,
    custom_conditions: &[&str],
) -> Vec<CoverageEntry> {
    specs
        .iter()
        .map(|spec| evaluate_route(spec, from_file, mode, custom_conditions))
        .collect()
}

/// One dependency edge in the walked package graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
}

/// Result of walking a route's transitive dependency graph.
#[derive(Debug, Clone, PartialEq)]
pub struct CoverageGraph {
    pub entries: Vec<CoverageEntry>,
    /// Entry indices for the requested root specifiers.
    pub roots: Vec<usize>,
    pub edges: Vec<GraphEdge>,
}

fn package_key(r: &Resolved) -> PathBuf {
    r.package_json.clone().unwrap_or_else(|| r.path.clone())
}

/// Runtime dependency names declared by a resolved package.
/// `optionalDependencies` are included and flagged; malformed dependency
/// metadata is an explicit `InvalidConfig` error.
fn package_dependencies(entry: &CoverageEntry) -> Result<Vec<(String, bool)>, crate::ResolveError> {
    let Some(r) = &entry.resolved else {
        return Ok(Vec::new());
    };
    let Some(pj) = &r.package_json else {
        return Ok(Vec::new());
    };
    let Some(v) = crate::read_json(pj) else {
        return Err(crate::ResolveError::InvalidConfig {
            path: pj.clone(),
            msg: "unparsable package.json".into(),
        });
    };
    let mut out: Vec<(String, bool)> = Vec::new();
    for (field, optional) in [("dependencies", false), ("optionalDependencies", true)] {
        let Some(val) = v.get(field) else {
            continue;
        };
        let Some(map) = val.as_object() else {
            return Err(crate::ResolveError::InvalidConfig {
                path: pj.clone(),
                msg: format!("{field} must be an object"),
            });
        };
        for (name, req) in map {
            if !req.is_string() {
                return Err(crate::ResolveError::InvalidConfig {
                    path: pj.clone(),
                    msg: format!("{field}.{name} must be a string"),
                });
            }
            if !out.iter().any(|(n, _)| n == name) {
                out.push((name.clone(), optional));
            }
        }
    }
    Ok(out)
}

fn unresolved_entry(spec: &str, error: String) -> CoverageEntry {
    CoverageEntry {
        spec: spec.to_string(),
        package: Some(spec.to_string()),
        route: spec.to_string(),
        resolved: None,
        error: Some(error),
        types: None,
        promotion: PromotionAttempt::NoTypes,
        executed: None,
        decision: DecisionCode::Unresolved,
        depth: 0,
        via: None,
        dependencies: Vec::new(),
    }
}

struct PendingRoute {
    spec: String,
    from_file: PathBuf,
    depth: usize,
    via: Option<String>,
    root: bool,
}

/// Resolve root specifiers, then walk each package's `dependencies` /
/// `optionalDependencies` transitively. Cycles and shared deps are visited
/// once; unresolved non-optional deps are recorded as `Unresolved` entries so
/// graph propagation stays conservative.
pub fn coverage_graph(
    specs: &[&str],
    from_file: &Path,
    mode: Mode,
    custom_conditions: &[&str],
) -> CoverageGraph {
    let mut graph = CoverageGraph {
        entries: Vec::new(),
        roots: Vec::new(),
        edges: Vec::new(),
    };
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut unresolved_seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<PendingRoute> = specs
        .iter()
        .map(|spec| PendingRoute {
            spec: (*spec).to_string(),
            from_file: from_file.to_path_buf(),
            depth: 0,
            via: None,
            root: true,
        })
        .collect();
    while let Some(p) = queue.pop_front() {
        let mut entry = evaluate_route(&p.spec, &p.from_file, mode, custom_conditions);
        entry.depth = p.depth;
        entry.via = p.via.clone();
        if p.root
            && let Some(r) = &entry.resolved
        {
            seen.insert(package_key(r));
        }
        match package_dependencies(&entry) {
            Ok(deps) => {
                entry.dependencies = deps.iter().map(|(n, _)| n.clone()).collect();
                let idx = graph.entries.len();
                graph.entries.push(entry);
                if p.root {
                    graph.roots.push(idx);
                }
                let Some(r) = &graph.entries[idx].resolved else {
                    continue;
                };
                let from_path = r.path.clone();
                let from_label = graph.entries[idx]
                    .package
                    .clone()
                    .unwrap_or_else(|| p.spec.clone());
                for (dep, optional) in deps {
                    match resolve(&dep, &from_path, mode, custom_conditions) {
                        Ok(r) => {
                            let to = package_name(&r).unwrap_or_else(|| dep.clone());
                            graph.edges.push(GraphEdge {
                                from: from_label.clone(),
                                to,
                            });
                            let key = package_key(&r);
                            if seen.insert(key) {
                                queue.push_back(PendingRoute {
                                    spec: dep,
                                    from_file: from_path.clone(),
                                    depth: p.depth + 1,
                                    via: Some(from_label.clone()),
                                    root: false,
                                });
                            }
                        }
                        Err(e) => {
                            if optional {
                                continue;
                            }
                            graph.edges.push(GraphEdge {
                                from: from_label.clone(),
                                to: dep.clone(),
                            });
                            if unresolved_seen.insert(dep.clone()) {
                                let mut u = unresolved_entry(&dep, e.to_string());
                                u.depth = p.depth + 1;
                                u.via = Some(from_label.clone());
                                graph.entries.push(u);
                            }
                        }
                    }
                }
            }
            Err(e) => {
                let msg = e.to_string();
                let path = match &e {
                    crate::ResolveError::InvalidConfig { path, .. } => path.clone(),
                    _ => entry
                        .resolved
                        .as_ref()
                        .map(|r| r.path.clone())
                        .unwrap_or_default(),
                };
                entry.error = Some(msg.clone());
                entry.types = None;
                entry.promotion = PromotionAttempt::InvalidConfig { path, msg };
                entry.executed = None;
                entry.decision = DecisionCode::StayDynamic(StayCode::InvalidTypesConfig);
                let idx = graph.entries.len();
                graph.entries.push(entry);
                if p.root {
                    graph.roots.push(idx);
                }
            }
        }
    }
    graph
}

/// Package-level propagated classification for a walked graph. `effective` is
/// the lowest rung across the package and every transitively reachable
/// dependency, so a promotion only propagates upward through the whole graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphPackageClass {
    pub package: String,
    pub own: Class,
    pub effective: Class,
    pub dependencies: Vec<(String, Class)>,
}

/// Compute per-package own and propagated (transitive-minimum) classes.
pub fn classify_graph(graph: &CoverageGraph) -> Vec<GraphPackageClass> {
    let mut own: BTreeMap<String, Class> = BTreeMap::new();
    let mut deps_map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in &graph.entries {
        let name = e.package.clone().unwrap_or_else(|| format!("<{}>", e.spec));
        let c = e.decision.class();
        own.entry(name.clone())
            .and_modify(|old| {
                if c.rank() < old.rank() {
                    *old = c;
                }
            })
            .or_insert(c);
        deps_map.entry(name).or_default();
    }
    for edge in &graph.edges {
        deps_map
            .entry(edge.from.clone())
            .or_default()
            .insert(edge.to.clone());
    }
    let mut out = Vec::new();
    for (name, own_class) in &own {
        let mut effective = *own_class;
        let mut stack = vec![name.clone()];
        let mut visited = BTreeSet::new();
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            if let Some(c) = own.get(&cur) {
                if c.rank() < effective.rank() {
                    effective = *c;
                }
            } else if Class::Dynamic.rank() < effective.rank() {
                effective = Class::Dynamic;
            }
            if let Some(ds) = deps_map.get(&cur) {
                for d in ds {
                    stack.push(d.clone());
                }
            }
        }
        let dependencies: Vec<(String, Class)> = deps_map
            .get(name)
            .map(|ds| {
                ds.iter()
                    .map(|d| (d.clone(), own.get(d).copied().unwrap_or(Class::Dynamic)))
                    .collect()
            })
            .unwrap_or_default();
        out.push(GraphPackageClass {
            package: name.clone(),
            own: *own_class,
            effective,
            dependencies,
        });
    }
    out
}

pub fn render_graph_classes(classes: &[GraphPackageClass]) -> String {
    let mut s = String::from("anagama graph classification\n");
    for c in classes {
        let deps: Vec<String> = c
            .dependencies
            .iter()
            .map(|(n, cl)| format!("{}={}", sanitize_field(n), cl.label()))
            .collect();
        s.push_str(&format!(
            "{}: own={} effective={} deps={}\n",
            sanitize_field(&c.package),
            c.own.label(),
            c.effective.label(),
            deps.join(",")
        ));
    }
    s
}

pub fn render_graph(graph: &CoverageGraph) -> String {
    let mut s =
        String::from("anagama dependency graph (promotion decisions recorded; compile-only)\n");
    for (i, e) in graph.entries.iter().enumerate() {
        let via = e
            .via
            .as_deref()
            .map(sanitize_field)
            .unwrap_or_else(|| "-".into());
        let deps: Vec<String> = e.dependencies.iter().map(|d| sanitize_field(d)).collect();
        let pkg = e.package.as_deref().map(sanitize_field).unwrap_or_default();
        s.push_str(&format!(
            "[{i}] depth={} via={} package={} route={} decision={} class={} deps={}\n",
            e.depth,
            via,
            pkg,
            sanitize_field(&e.route),
            e.decision.as_str(),
            e.decision.class().label(),
            deps.join(",")
        ));
    }
    for edge in &graph.edges {
        s.push_str(&format!(
            "edge {} -> {}\n",
            sanitize_field(&edge.from),
            sanitize_field(&edge.to)
        ));
    }
    s
}

/// Escape control characters so untrusted fields stay on one report line.
pub fn sanitize_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn sanitize_path(p: &Path) -> String {
    sanitize_field(&p.to_string_lossy())
}

pub fn render_coverage(entries: &[CoverageEntry]) -> String {
    let mut s = String::from("anagama coverage (promotion decisions recorded; compile-only)\n");
    for e in entries {
        match &e.resolved {
            Some(r) => {
                let promo = match &e.promotion {
                    PromotionAttempt::Ready { types } => {
                        format!("ready(types={})", sanitize_path(types))
                    }
                    PromotionAttempt::NoTypes => "no-types".to_string(),
                    PromotionAttempt::NotPromotable { reason } => {
                        format!("not-promotable({})", sanitize_field(reason))
                    }
                    PromotionAttempt::InvalidConfig { path, msg } => format!(
                        "invalid-config({}: {})",
                        sanitize_path(path),
                        sanitize_field(msg)
                    ),
                };
                let exec = match &e.executed {
                    Some(PromotionOutcome::Promoted {
                        sealed_fns, class, ..
                    }) => format!(" executed=Promoted({sealed_fns} fns, {})", class.label()),
                    Some(PromotionOutcome::StayDynamic { code, reason }) => format!(
                        " executed=StayDynamic({}, {})",
                        code.as_str(),
                        sanitize_field(reason)
                    ),
                    Some(PromotionOutcome::NotPromotable { code, reason }) => format!(
                        " executed=NotPromotable({}, {})",
                        code.as_str(),
                        sanitize_field(reason)
                    ),
                    None => String::new(),
                };
                let pkg = e.package.as_deref().map(sanitize_field).unwrap_or_default();
                s.push_str(&format!(
                    "{} -> {} [{:?}] package={} route={} promotion={promo} decision={} class={}{exec}\n",
                    sanitize_field(&e.spec),
                    sanitize_path(&r.path),
                    r.format,
                    pkg,
                    sanitize_field(&e.route),
                    e.decision.as_str(),
                    e.decision.class().label(),
                ));
            }
            None => s.push_str(&format!(
                "{} -> ERROR {} decision={}\n",
                sanitize_field(&e.spec),
                sanitize_field(e.error.as_deref().unwrap_or_default()),
                e.decision.as_str()
            )),
        }
    }
    s
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClassTally {
    pub sealed: usize,
    pub guarded: usize,
    pub dynamic: usize,
    pub exotic: usize,
}

impl ClassTally {
    pub fn add(&mut self, c: Class) {
        match c {
            Class::Sealed => self.sealed += 1,
            Class::Guarded => self.guarded += 1,
            Class::Dynamic => self.dynamic += 1,
            Class::Exotic => self.exotic += 1,
        }
    }

    pub fn total(&self) -> usize {
        self.sealed + self.guarded + self.dynamic + self.exotic
    }

    /// Percent of routes on the sealed rung (integer, truncated).
    pub fn sealed_percent(&self) -> usize {
        match self.total() {
            0 => 0,
            n => self.sealed * 100 / n,
        }
    }
}

/// Classification for one package: S/G/D/exotic counts plus per-route rungs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageClass {
    pub package: String,
    pub tally: ClassTally,
    pub routes: Vec<(String, Class)>,
}

impl PackageClass {
    /// Package-wide rung: the lowest rung across its routes (a package is
    /// only S when every route is S).
    pub fn class(&self) -> Class {
        if self.tally.exotic > 0 {
            Class::Exotic
        } else if self.tally.dynamic > 0 {
            Class::Dynamic
        } else if self.tally.guarded > 0 {
            Class::Guarded
        } else {
            Class::Sealed
        }
    }
}

/// Aggregate coverage entries per package and per route.
pub fn classify_packages(entries: &[CoverageEntry]) -> Vec<PackageClass> {
    let mut map: BTreeMap<String, PackageClass> = BTreeMap::new();
    for e in entries {
        let name = e.package.clone().unwrap_or_else(|| format!("<{}>", e.spec));
        let class = e.decision.class();
        let pc = map.entry(name.clone()).or_insert_with(|| PackageClass {
            package: name,
            tally: ClassTally::default(),
            routes: Vec::new(),
        });
        pc.tally.add(class);
        pc.routes.push((e.route.clone(), class));
    }
    map.into_values().collect()
}

pub fn render_classification(classes: &[PackageClass]) -> String {
    let mut s = String::from("anagama package classification\n");
    for pc in classes {
        s.push_str(&format!(
            "{}: class={} S={} G={} D={} X={} sealed={}% routes=",
            sanitize_field(&pc.package),
            pc.class().label(),
            pc.tally.sealed,
            pc.tally.guarded,
            pc.tally.dynamic,
            pc.tally.exotic,
            pc.tally.sealed_percent(),
        ));
        let routes: Vec<String> = pc
            .routes
            .iter()
            .map(|(route, class)| format!("{}={}", sanitize_field(route), class.label()))
            .collect();
        s.push_str(&routes.join(","));
        s.push('\n');
    }
    s
}

/// One package whose rung changed between two builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotionDelta {
    pub package: String,
    pub from: Class,
    pub to: Class,
}

impl PromotionDelta {
    pub fn is_promotion(&self) -> bool {
        self.to.rank() > self.from.rank()
    }

    pub fn is_regression(&self) -> bool {
        self.to.rank() < self.from.rank()
    }
}

/// Compare two builds' package classifications, recording every changed rung.
pub fn promotion_delta(previous: &[PackageClass], current: &[PackageClass]) -> Vec<PromotionDelta> {
    let prev: BTreeMap<&str, Class> = previous
        .iter()
        .map(|p| (p.package.as_str(), p.class()))
        .collect();
    current
        .iter()
        .filter_map(|cur| {
            let from = *prev.get(cur.package.as_str())?;
            let to = cur.class();
            (from != to).then(|| PromotionDelta {
                package: cur.package.clone(),
                from,
                to,
            })
        })
        .collect()
}

pub fn render_delta(deltas: &[PromotionDelta]) -> String {
    let mut s = String::from("anagama promotion delta\n");
    for d in deltas {
        let kind = if d.is_promotion() {
            "promoted"
        } else if d.is_regression() {
            "regressed"
        } else {
            "unchanged"
        };
        s.push_str(&format!(
            "{}: {} -> {} ({kind})\n",
            sanitize_field(&d.package),
            d.from.label(),
            d.to.label()
        ));
    }
    s
}

#[cfg(test)]
mod promotion_tests {
    use super::*;
    use crate::tests::Tree;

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
            Some(PromotionOutcome::Promoted {
                sealed_fns, class, ..
            }) => {
                assert!(*sealed_fns >= 1);
                // an exported top-level entry adds a guarded `main` placement.
                assert_eq!(*class, Class::Guarded);
            }
            other => panic!("expected Promoted, got {other:?}"),
        }
        assert_eq!(cov[0].decision, DecisionCode::PromotedG);
        let text = render_coverage(&cov);
        assert!(text.contains("executed=Promoted"), "{text}");
        assert!(text.contains("decision=promoted:G"), "{text}");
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
            "declare function other(x: number): number;",
        );
        let cov = coverage_report(&["pkg"], &t.from(), Mode::Require, &[]);
        match &cov[0].executed {
            Some(PromotionOutcome::StayDynamic { code, reason }) => {
                assert_eq!(*code, StayCode::DynamicFunctions);
                assert!(reason.contains("implicit"), "{reason}");
            }
            other => panic!("expected StayDynamic, got {other:?}"),
        }
        assert_eq!(
            cov[0].decision,
            DecisionCode::StayDynamic(StayCode::DynamicFunctions)
        );
        let text = render_coverage(&cov);
        assert!(
            text.contains("decision=stay-dynamic:dynamic-functions"),
            "{text}"
        );
    }

    #[test]
    fn external_declarations_promote_untyped_esm_entry() {
        let t = Tree::new("promo3");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","type":"module","main":"index.js","types":"index.d.ts"}"#,
        );
        t.w(
            "node_modules/pkg/index.js",
            "export function dbl(x) { return x * 2; }\n",
        );
        t.w(
            "node_modules/pkg/index.d.ts",
            "export declare function dbl(x: number): number;",
        );
        let cov = coverage_report(&["pkg"], &t.from(), Mode::Require, &[]);
        assert_eq!(cov[0].decision, DecisionCode::PromotedG, "{:?}", cov[0]);
        match &cov[0].executed {
            Some(PromotionOutcome::Promoted { sealed_fns, .. }) => assert!(*sealed_fns >= 1),
            other => panic!("expected Promoted, got {other:?}"),
        }
    }

    #[test]
    fn malformed_external_declaration_is_explicit() {
        let t = Tree::new("promo4");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","type":"module","main":"index.js","types":"index.d.ts"}"#,
        );
        t.w(
            "node_modules/pkg/index.js",
            "export function dbl(x) { return x * 2; }\n",
        );
        t.w(
            "node_modules/pkg/index.d.ts",
            "export declare function dbl(x: number): ;",
        );
        let cov = coverage_report(&["pkg"], &t.from(), Mode::Require, &[]);
        match &cov[0].executed {
            Some(PromotionOutcome::StayDynamic { code, reason }) => {
                assert_eq!(*code, StayCode::InvalidTypesConfig);
                assert!(reason.contains("malformed declaration"), "{reason}");
            }
            other => panic!("expected StayDynamic, got {other:?}"),
        }
    }

    #[test]
    fn guarded_entry_records_g_rung() {
        let t = Tree::new("promog");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.ts","types":"index.d.ts"}"#,
        );
        t.w(
            "node_modules/pkg/index.ts",
            "export function dec(s: string): number { const o = JSON.parse(s) as {a: number}; return o.a; }\n",
        );
        t.w(
            "node_modules/pkg/index.d.ts",
            "export declare function dec(s: string): number;",
        );
        let cov = coverage_report(&["pkg"], &t.from(), Mode::Require, &[]);
        assert_eq!(cov[0].decision, DecisionCode::PromotedG);
        let pc = classify_packages(&cov);
        assert_eq!(pc[0].tally.guarded, 1);
        assert_eq!(pc[0].class(), Class::Guarded);
    }

    #[test]
    fn json_and_unresolved_get_distinct_decisions() {
        let t = Tree::new("promojson");
        t.w(
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"data.json"}"#,
        );
        t.w("node_modules/pkg/data.json", r#"{"a":1}"#);
        let cov = coverage_report(&["pkg", "missing"], &t.from(), Mode::Require, &[]);
        assert_eq!(
            cov[0].decision,
            DecisionCode::NotPromotable(StayCode::JsonModule)
        );
        assert_eq!(cov[1].decision, DecisionCode::Unresolved);
        let text = render_coverage(&cov);
        assert!(text.contains("not-promotable:json-module"), "{text}");
        assert!(text.contains("ERROR"), "{text}");
    }

    #[test]
    fn delta_records_upward_and_regression() {
        let mk = |name: &str, c: Class| PackageClass {
            package: name.into(),
            tally: {
                let mut t = ClassTally::default();
                t.add(c);
                t
            },
            routes: vec![(name.into(), c)],
        };
        let prev = vec![mk("a", Class::Dynamic), mk("b", Class::Guarded)];
        let cur = vec![mk("a", Class::Sealed), mk("b", Class::Dynamic)];
        let d = promotion_delta(&prev, &cur);
        assert_eq!(d.len(), 2);
        assert!(d.iter().any(|x| x.package == "a" && x.is_promotion()));
        assert!(d.iter().any(|x| x.package == "b" && x.is_regression()));
        let text = render_delta(&d);
        assert!(text.contains("a: D -> S (promoted)"), "{text}");
        assert!(text.contains("b: G -> D (regressed)"), "{text}");
    }

    #[test]
    fn coverage_render_sanitizes_untrusted_fields() {
        let t = Tree::new("safeout");
        let cov = coverage_report(&["evil\npkg"], &t.from(), Mode::Require, &[]);
        let text = render_coverage(&cov);
        assert!(!text.contains("evil\npkg"), "{text}");
        assert!(text.contains("evil\\npkg"), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
    }
}
