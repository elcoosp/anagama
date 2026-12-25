//! D->S promotion pipeline, decision recording and package classification
//! (ADR-51, Q8).
//!
//! Promotion is compile-only: the resolved entry is parsed, seal-classified
//! and lowered through the sealed pipeline. Nothing in the package is
//! executed. Every route ends with a coded `DecisionCode`; `S`/`G` routes are
//! promotions, everything else stays on the dynamic rung with a reason.
//! Reports sanitize untrusted fields (package names, specifiers, paths,
//! reasons) so a hostile package.json cannot forge extra output lines.

use crate::types::{PromotionAttempt, TYPESCRIPT_VERSION, package_name, promotion_attempt_for};
use crate::{Mode, Resolved, resolve, split_package_spec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
    let src = match std::fs::read_to_string(&r.path) {
        Ok(s) => s,
        Err(e) => {
            return PromotionOutcome::StayDynamic {
                code: StayCode::UnreadableEntry,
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
            code: StayCode::ParseError,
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
            code: StayCode::DynamicFunctions,
            reason: format!(
                "implicit types in entry (dynamic rung): {}",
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
        .map(
            |spec| match resolve(spec, from_file, mode, custom_conditions) {
                Ok(r) => {
                    let (spec_pkg, subpath) = split_package_spec(spec);
                    let pkg = package_name(&r).or(Some(spec_pkg));
                    match promotion_attempt_for(
                        &r,
                        &subpath,
                        mode,
                        custom_conditions,
                        TYPESCRIPT_VERSION,
                    ) {
                        Ok(promotion) => {
                            let types = match &promotion {
                                PromotionAttempt::Ready { types } => Some(types.clone()),
                                _ => None,
                            };
                            let executed = types.as_ref().map(|tp| attempt_promotion(&r, tp));
                            let decision = decision_for_attempt(&promotion, &executed);
                            CoverageEntry {
                                spec: (*spec).to_string(),
                                package: pkg,
                                route: (*spec).to_string(),
                                resolved: Some(r),
                                error: None,
                                types,
                                promotion,
                                executed,
                                decision,
                            }
                        }
                        Err(e) => {
                            let path = match &e {
                                crate::ResolveError::InvalidConfig { path, .. } => path.clone(),
                                _ => r.path.clone(),
                            };
                            let msg = e.to_string();
                            CoverageEntry {
                                spec: (*spec).to_string(),
                                package: pkg,
                                route: (*spec).to_string(),
                                resolved: Some(r),
                                error: Some(msg.clone()),
                                types: None,
                                promotion: PromotionAttempt::InvalidConfig { path, msg },
                                executed: None,
                                decision: DecisionCode::StayDynamic(StayCode::InvalidTypesConfig),
                            }
                        }
                    }
                }
                Err(e) => CoverageEntry {
                    spec: (*spec).to_string(),
                    package: None,
                    route: (*spec).to_string(),
                    resolved: None,
                    error: Some(e.to_string()),
                    types: None,
                    promotion: PromotionAttempt::NoTypes,
                    executed: None,
                    decision: DecisionCode::Unresolved,
                },
            },
        )
        .collect()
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
            "declare function dbl(x: number): number;",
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
