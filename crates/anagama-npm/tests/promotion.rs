//! Fixture-package integration tests for resolution conditions, .d.ts/@types
//! discovery, typesVersions and D->S promotion decision recording (ADR-51).

use anagama_npm::{
    Class, DecisionCode, Mode, PromotionAttempt, PromotionOutcome, StayCode, classify_packages,
    coverage_report, discover_types_for, discover_types_with_version, render_classification,
    render_coverage, resolve,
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
        "json-pkg",
        "missing-pkg",
    ];
    let cov = coverage_report(&specs, &from, Mode::Require, &[]);
    assert_eq!(cov.len(), specs.len());
    assert_eq!(cov[0].decision, DecisionCode::PromotedS);
    assert_eq!(cov[1].decision, DecisionCode::PromotedG);
    assert_eq!(
        cov[2].decision,
        DecisionCode::StayDynamic(StayCode::DynamicFunctions)
    );
    assert_eq!(
        cov[3].decision,
        DecisionCode::NotPromotable(StayCode::JsonModule)
    );
    assert_eq!(cov[4].decision, DecisionCode::Unresolved);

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
    assert_eq!(untyped.class(), Class::Dynamic);
    assert_eq!(untyped.tally.dynamic, 1);

    let report = render_classification(&classes);
    assert!(report.contains("sealed-pkg: class=S"), "{report}");
    assert!(report.contains("guarded-pkg: class=G"), "{report}");
    assert!(report.contains("untyped-pkg: class=D"), "{report}");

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
