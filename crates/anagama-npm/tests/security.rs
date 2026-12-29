//! Adversarial regression corpus for module/package.json resolution.

use anagama_npm::{Mode, ResolveError, resolve};
use std::path::PathBuf;

struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "anagama-npm-security-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }
    fn write(&self, rel: &str, content: &str) {
        let p = self.root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    fn from(&self) -> PathBuf {
        self.root.join("consumer.js")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn exports_targets_cannot_escape_the_package_root() {
    let t = Tree::new("exports-escape");
    t.write(
        "node_modules/pkg/package.json",
        r#"{"name":"pkg","exports":{".":"./../outside.js","./x/*":"./sub/*"}}"#,
    );
    t.write("node_modules/pkg/index.js", "1");
    t.write("node_modules/outside.js", "secret");

    let err = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap_err();
    assert!(
        matches!(err, ResolveError::InvalidConfig { .. }),
        "expected InvalidConfig, got {err:?}"
    );
    assert!(err.to_string().contains("escapes package root"), "{err}");

    // A pattern capture containing `..` must also be rejected after
    // substitution, not read through the join.
    let err = resolve("pkg/x/../../outside.js", &t.from(), Mode::Require, &[]).unwrap_err();
    assert!(
        matches!(
            err,
            ResolveError::InvalidConfig { .. } | ResolveError::NotFound { .. }
        ),
        "escaping subpath must be rejected, got {err:?}"
    );
}

#[test]
fn imports_targets_cannot_escape_and_overlapping_pattern_does_not_panic() {
    let t = Tree::new("imports-escape");
    t.write(
        "package.json",
        r##"{"name":"root","imports":{"#escape":"./../secret.js","#a*a":"./x.js","#ok":"./ok.js"}}"##,
    );
    t.write("ok.js", "module.exports = 1");
    t.write("secret.js", "module.exports = 2");

    let err = resolve("#escape", &t.from(), Mode::Import, &[]).unwrap_err();
    assert!(
        matches!(err, ResolveError::InvalidConfig { .. }),
        "expected InvalidConfig, got {err:?}"
    );
    assert!(err.to_string().contains("escapes package root"), "{err}");

    // `#a*a` with specifier `#a` previously sliced `spec[2..1]` and
    // panicked; it must simply not match.
    let err = resolve("#a", &t.from(), Mode::Import, &[]).unwrap_err();
    assert!(
        matches!(err, ResolveError::PackageImportNotDefined { .. }),
        "expected PackageImportNotDefined, got {err:?}"
    );

    let ok = resolve("#ok", &t.from(), Mode::Import, &[]).unwrap();
    assert_eq!(
        std::fs::canonicalize(&ok.path).unwrap(),
        std::fs::canonicalize(t.root.join("ok.js")).unwrap()
    );
}

#[test]
fn bare_subpaths_cannot_escape_node_modules() {
    let t = Tree::new("bare-subpath");
    t.write("node_modules/pkg/index.js", "module.exports = 1");
    t.write("outside.js", "secret");
    let err = resolve("pkg/../../outside.js", &t.from(), Mode::Require, &[]).unwrap_err();
    assert!(matches!(err, ResolveError::NotFound { .. }), "{err:?}");
}

#[test]
fn malformed_package_json_is_an_explicit_error() {
    let t = Tree::new("malformed");
    t.write("node_modules/pkg/package.json", "{ not json");
    t.write("node_modules/pkg/index.js", "1");
    let err = resolve("pkg", &t.from(), Mode::Require, &[]).unwrap_err();
    assert!(
        matches!(err, ResolveError::InvalidConfig { .. }),
        "expected InvalidConfig, got {err:?}"
    );
}

#[test]
fn relative_parent_specifiers_remain_available_to_code() {
    let t = Tree::new("relative-parent");
    t.write("lib/outside.js", "module.exports = 1");
    t.write("pkg/consumer.js", "module.exports = 2");
    let from = t.root.join("pkg/consumer.js");
    let r = resolve("../lib/outside.js", &from, Mode::Require, &[]).unwrap();
    assert_eq!(
        std::fs::canonicalize(&r.path).unwrap(),
        std::fs::canonicalize(t.root.join("lib/outside.js")).unwrap()
    );
}

#[test]
fn package_type_lookup_rejects_unparsable_nearest_config() {
    let t = Tree::new("package-type");
    t.write("pkg/package.json", "{");
    t.write("pkg/a.js", "1");
    let err = anagama_npm::package_type(&t.root.join("pkg/a.js")).unwrap_err();
    assert!(matches!(err, ResolveError::InvalidConfig { .. }), "{err:?}");
}
