//! Fixture-package integration tests for resolution conditions, .d.ts/@types
//! discovery, typesVersions and D->S promotion decision recording (ADR-51).

use anagama_npm::{
    Class, DecisionCode, Mode, PromotionAttempt, PromotionOutcome, StayCode, classify_graph,
    classify_packages, coverage_graph, coverage_report, discover_types_for,
    discover_types_with_version, render_classification, render_coverage, render_graph,
    render_graph_classes, resolve,
};
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn from(name: &str) -> PathBuf {
    fixture(name).join("src/main.ts")
}

#[test]
fn exports_conditions_select_types_per_subpath_and_mode() {
    let root = fixture("exports-types");
    let from = from("exports-types");

    let r = resolve("typed-exports", &from, Mode::Import, &[]).unwrap();
    assert!(r.path.ends_with("dist/index.mjs"), "{r:?}");
    assert_eq!(
        discover_types_for(&r, "", Mode::Import, &[]).unwrap(),
        Some(root.join("node_modules/typed-exports/dist/index.d.ts"))
    );

    let imp = resolve("typed-exports/sub", &from, Mode::Import, &[]).unwrap();
    assert!(imp.path.ends_with("dist/sub.mjs"), "{imp:?}");
    assert_eq!(
        discover_types_for(&imp, "sub", Mode::Import, &[]).unwrap(),
        Some(root.join("node_modules/typed-exports/dist/sub.d.mts"))
    );

    let req = resolve("typed-exports/sub", &from, Mode::Require, &[]).unwrap();
    assert!(req.path.ends_with("dist/sub.cjs"), "{req:?}");
    assert_eq!(
        discover_types_for(&req, "sub", Mode::Require, &[]).unwrap(),
        Some(root.join("node_modules/typed-exports/dist/sub.d.cts"))
    );

    let pat = resolve("typed-exports/features/alpha", &from, Mode::Require, &[]).unwrap();
    assert!(pat.path.ends_with("dist/features/alpha.js"), "{pat:?}");
    assert_eq!(
        discover_types_for(&pat, "features/alpha", Mode::Require, &[]).unwrap(),
        Some(root.join("node_modules/typed-exports/dist/features/alpha.d.ts"))
    );
}

#[test]
fn types_versions_maps_subpaths_and_selects_by_version() {
    let root = fixture("types-versions");
    let from = from("types-versions");

    let root_entry = resolve("tv-pkg", &from, Mode::Require, &[]).unwrap();
    assert_eq!(
        discover_types_for(&root_entry, "", Mode::Require, &[]).unwrap(),
        Some(root.join("node_modules/tv-pkg/index.d.ts"))
    );

    let sub = resolve("tv-pkg/sub", &from, Mode::Require, &[]).unwrap();
    assert_eq!(
        discover_types_with_version(&sub, "sub", Mode::Require, &[], "5.9.0").unwrap(),
        Some(root.join("node_modules/tv-pkg/types-5/sub.d.ts"))
    );
    assert_eq!(
        discover_types_with_version(&sub, "sub", Mode::Require, &[], "3.9.0").unwrap(),
        Some(root.join("node_modules/tv-pkg/types-4/sub.d.ts"))
    );

    let feat = resolve("tv-pkg/feat/a", &from, Mode::Require, &[]).unwrap();
    assert_eq!(
        discover_types_with_version(&feat, "feat/a", Mode::Require, &[], "5.9.0").unwrap(),
        Some(root.join("node_modules/tv-pkg/types-5/feat/a.d.ts"))
    );
}

#[test]
fn at_types_packages_are_discovered_for_plain_and_scoped_names() {
    let root = fixture("at-types");
    let from = from("at-types");

    let r = resolve("untyped-dep", &from, Mode::Require, &[]).unwrap();
    assert_eq!(
        discover_types_for(&r, "", Mode::Require, &[]).unwrap(),
        Some(root.join("node_modules/@types/untyped-dep/lib/index.d.ts"))
    );

    let s = resolve("@scope/thing", &from, Mode::Require, &[]).unwrap();
    assert_eq!(
        discover_types_for(&s, "", Mode::Require, &[]).unwrap(),
        Some(root.join("node_modules/@types/scope__thing/index.d.ts"))
    );
}

#[test]
fn promotion_decisions_are_recorded_per_route_and_classified() {
    let from = from("classification");
    let specs = [
        "sealed-pkg",
        "guarded-pkg",
        "untyped-pkg",
        "untyped-dynamic-pkg",
        "json-pkg",
        "missing-pkg",
    ];
    let cov = coverage_report(&specs, &from, Mode::Require, &[]);
    assert_eq!(cov.len(), specs.len());
    assert_eq!(cov[0].decision, DecisionCode::PromotedS);
    assert_eq!(cov[1].decision, DecisionCode::PromotedG);
    assert_eq!(cov[2].decision, DecisionCode::PromotedG);
    assert_eq!(
        cov[3].decision,
        DecisionCode::StayDynamic(StayCode::DynamicFunctions)
    );
    assert_eq!(
        cov[4].decision,
        DecisionCode::NotPromotable(StayCode::JsonModule)
    );
    assert_eq!(cov[5].decision, DecisionCode::Unresolved);

    match &cov[0].executed {
        Some(PromotionOutcome::Promoted { class, .. }) => assert_eq!(*class, Class::Sealed),
        other => panic!("expected sealed promotion, got {other:?}"),
    }
    assert_eq!(cov[2].package.as_deref(), Some("untyped-pkg"));

    let classes = classify_packages(&cov);
    let sealed = classes.iter().find(|c| c.package == "sealed-pkg").unwrap();
    assert_eq!(sealed.class(), Class::Sealed);
    assert_eq!(sealed.tally.sealed, 1);
    let guarded = classes.iter().find(|c| c.package == "guarded-pkg").unwrap();
    assert_eq!(guarded.class(), Class::Guarded);
    let untyped = classes.iter().find(|c| c.package == "untyped-pkg").unwrap();
    assert_eq!(untyped.class(), Class::Guarded);
    assert_eq!(untyped.tally.guarded, 1);
    let untyped_dyn = classes
        .iter()
        .find(|c| c.package == "untyped-dynamic-pkg")
        .unwrap();
    assert_eq!(untyped_dyn.class(), Class::Dynamic);
    assert_eq!(untyped_dyn.tally.dynamic, 1);

    let report = render_classification(&classes);
    assert!(report.contains("sealed-pkg: class=S"), "{report}");
    assert!(report.contains("guarded-pkg: class=G"), "{report}");
    assert!(report.contains("untyped-pkg: class=G"), "{report}");
    assert!(report.contains("untyped-dynamic-pkg: class=D"), "{report}");

    let text = render_coverage(&cov);
    assert!(
        text.contains("package=sealed-pkg route=sealed-pkg"),
        "{text}"
    );
    assert!(text.contains("promotion=ready"), "{text}");
    assert!(text.contains("decision=promoted:S"), "{text}");
    assert!(text.contains("decision=promoted:G"), "{text}");
    assert!(
        text.contains("decision=stay-dynamic:dynamic-functions"),
        "{text}"
    );
    assert!(
        text.contains("decision=not-promotable:json-module"),
        "{text}"
    );
    assert!(text.contains("decision=unresolved"), "{text}");
}

#[test]
fn report_output_is_sanitized() {
    let from = from("classification");
    let cov = coverage_report(&["bad\nspec\u{2028}x"], &from, Mode::Require, &[]);
    let text = render_coverage(&cov);
    assert!(!text.contains("bad\nspec"), "{text}");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    let _ = PromotionAttempt::NoTypes;
}

#[test]
fn graph_walks_transitive_dependencies_and_consumes_at_types() {
    let from = from("graph");
    let graph = coverage_graph(&["app-pkg"], &from, Mode::Require, &[]);
    let entry = |name: &str| {
        graph
            .entries
            .iter()
            .find(|e| e.package.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing package {name}: {graph:?}"))
    };

    let app = entry("app-pkg");
    assert_eq!(app.depth, 0);
    assert_eq!(app.decision, DecisionCode::PromotedG);
    assert_eq!(
        app.dependencies,
        vec!["mid-pkg", "cycle-pkg", "absent-optional"]
    );

    let mid = entry("mid-pkg");
    assert_eq!(mid.depth, 1);
    assert_eq!(mid.via.as_deref(), Some("app-pkg"));
    assert_eq!(mid.decision, DecisionCode::PromotedG);
    match &mid.promotion {
        PromotionAttempt::Ready { types } => {
            assert!(types.ends_with("@types/mid-pkg/index.d.ts"), "{types:?}");
        }
        other => panic!("expected @types declaration, got {other:?}"),
    }

    let leaf = entry("leaf-pkg");
    assert_eq!(leaf.depth, 2);
    assert_eq!(leaf.via.as_deref(), Some("mid-pkg"));
    assert_eq!(leaf.decision, DecisionCode::PromotedG);

    let cycle = entry("cycle-pkg");
    assert_eq!(cycle.depth, 1);
    assert_eq!(cycle.decision, DecisionCode::PromotedG);

    // Cycles and diamonds visit each package once.
    assert_eq!(
        graph
            .entries
            .iter()
            .filter(|e| e.package.as_deref() == Some("mid-pkg"))
            .count(),
        1
    );
    assert_eq!(
        graph
            .entries
            .iter()
            .filter(|e| e.package.as_deref() == Some("leaf-pkg"))
            .count(),
        1
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.from == "leaf-pkg" && e.to == "mid-pkg"),
        "{:?}",
        graph.edges
    );
    assert!(
        graph
            .edges
            .iter()
            .any(|e| e.from == "cycle-pkg" && e.to == "app-pkg"),
        "{:?}",
        graph.edges
    );
    // A missing optional dependency is tolerated, not an unresolved blocker.
    assert!(!graph.entries.iter().any(|e| e.spec == "absent-optional"));

    let classes = classify_graph(&graph);
    let app_class = classes.iter().find(|c| c.package == "app-pkg").unwrap();
    assert_eq!(app_class.own, Class::Guarded);
    assert_eq!(app_class.effective, Class::Guarded);

    let text = render_graph(&graph);
    assert!(text.contains("package=app-pkg route=app-pkg"), "{text}");
    assert!(text.contains("edge mid-pkg -> leaf-pkg"), "{text}");
    assert!(
        text.contains("deps=mid-pkg,cycle-pkg,absent-optional"),
        "{text}"
    );
    let classes_text = render_graph_classes(&classes);
    assert!(
        classes_text.contains("app-pkg: own=G effective=G"),
        "{classes_text}"
    );
}

#[test]
fn graph_propagates_guarded_and_unresolved_classes() {
    let from = from("graph");
    let graph = coverage_graph(&["guard-user", "broken-dep-pkg"], &from, Mode::Require, &[]);
    let classes = classify_graph(&graph);
    let class = |name: &str| {
        classes
            .iter()
            .find(|c| c.package == name)
            .unwrap_or_else(|| panic!("missing class {name}: {classes:?}"))
    };

    let guard = class("guard-pkg");
    assert_eq!(guard.own, Class::Guarded);
    let guard_user = class("guard-user");
    assert_eq!(guard_user.own, Class::Sealed);
    assert_eq!(guard_user.effective, Class::Guarded);

    let broken = class("broken-dep-pkg");
    assert_eq!(broken.own, Class::Guarded);
    assert_eq!(broken.effective, Class::Dynamic);
    let absent = graph
        .entries
        .iter()
        .find(|e| e.spec == "absent-pkg")
        .expect("unresolved dependency entry");
    assert_eq!(absent.decision, DecisionCode::Unresolved);
    assert_eq!(absent.via.as_deref(), Some("broken-dep-pkg"));
    assert_eq!(absent.depth, 1);

    let text = render_graph_classes(&classes);
    assert!(text.contains("guard-user: own=S effective=G"), "{text}");
    assert!(text.contains("broken-dep-pkg: own=G effective=D"), "{text}");
}

#[test]
fn graph_malformed_dependency_config_is_explicit() {
    let from = from("graph");
    let graph = coverage_graph(&["bad-deps-pkg"], &from, Mode::Require, &[]);
    assert_eq!(graph.entries.len(), 1);
    let e = &graph.entries[0];
    assert_eq!(
        e.decision,
        DecisionCode::StayDynamic(StayCode::InvalidTypesConfig)
    );
    assert!(
        e.error
            .as_deref()
            .unwrap_or_default()
            .contains("dependencies must be an object"),
        "{:?}",
        e.error
    );
    assert!(matches!(
        e.promotion,
        PromotionAttempt::InvalidConfig { .. }
    ));
    assert!(e.executed.is_none());
    assert!(e.dependencies.is_empty());
}
