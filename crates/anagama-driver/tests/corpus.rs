//! Pristine-corpus skeleton harness (Batch FP): upstream-intact
//! libraries vendored under `examples/corpus/vendor/`, pinned by
//! `examples/corpus/manifest.json` (registry integrity + entry
//! byte length/hash for humans). Each lib's probe (pristine entry
//! bytes + suffix) must behave as recorded: Node sanity-runs the
//! probe; anagama either matches Node output or Errs with the pinned
//! converter/lowering substring (published loss). Flipping an
//! outcome requires updating the manifest deliberately.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/corpus")
}

fn parse_manifest() -> Vec<HashMap<String, serde_json::Value>> {
    let text = std::fs::read_to_string(corpus_root().join("manifest.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["libs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            e.as_object()
                .unwrap()
                .iter()
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect()
        })
        .collect()
}

fn node_bin() -> Option<String> {
    ["node", "/opt/homebrew/bin/node", "/usr/local/bin/node"]
        .iter()
        .find_map(|c| {
            std::process::Command::new(c)
                .arg("--version")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|_| c.to_string())
        })
}

#[test]
fn pristine_corpus_outcomes_pinned() {
    let libs = parse_manifest();
    assert_eq!(libs.len(), 496, "skeleton pins exactly 496 libs");
    let node = node_bin();
    let dir = std::env::temp_dir().join(format!("anagama-corpus-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("node_modules")).unwrap();
    // is-odd's dependency is vendored as a resolvable node_modules entry.
    #[cfg(unix)]
    {
        // Materialize every vendored dir (entries + dep-only packages
        // like mime-types/mime-db) into the temp node_modules. Real
        // directories, not symlinks: module resolution realpaths an
        // entry, and a symlinked package would lose the node_modules
        // walk-up that its dependencies rely on.
        fn copy_dir(from: &Path, to: &Path) {
            std::fs::create_dir_all(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap().flatten() {
                let src = entry.path();
                let dst = to.join(entry.file_name());
                if src.is_dir() {
                    copy_dir(&src, &dst);
                } else {
                    std::fs::copy(&src, &dst).unwrap();
                }
            }
        }
        let vendor = corpus_root().join("vendor");
        if let Ok(rd) = std::fs::read_dir(&vendor) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                copy_dir(&entry.path(), &dir.join("node_modules").join(&name));
            }
        }
    }
    for lib in &libs {
        let name = lib["name"].as_str().unwrap();
        let entry_rel = lib["entry"].as_str().unwrap();
        let entry_bytes = std::fs::read(corpus_root().join(entry_rel)).unwrap();
        assert_eq!(
            entry_bytes.len() as u64,
            lib["entry_bytes"].as_u64().unwrap(),
            "{name}: vendored entry size drift (pristine tripwire)"
        );
        let multi = lib
            .get("multi_file")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let probe = if multi {
            // Multi-file packages execute via absolute require of
            // the vendored entry (relative sub-imports resolve
            // against the vendored tree via the dir stack).
            let abs = corpus_root().join(entry_rel);
            format!(
                "const __lib = require({:?});{}",
                abs.to_string_lossy(),
                lib["probe_suffix"].as_str().unwrap()
            )
        } else {
            format!(
                "{}{}",
                String::from_utf8(entry_bytes).unwrap(),
                lib["probe_suffix"].as_str().unwrap()
            )
        };
        // Node sanity: the probe is valid upstream behavior.
        if let Some(node_bin) = &node {
            let ext = lib["node_ext"].as_str().unwrap();
            let f = dir.join(format!("{name}.{ext}"));
            std::fs::write(&f, &probe).unwrap();
            let run = Command::new(node_bin)
                .arg(&f)
                .env("NODE_PATH", dir.join("node_modules"))
                .output()
                .unwrap();
            assert!(run.status.success(), "{name}: node probe failed");
            let got: Vec<String> = String::from_utf8_lossy(&run.stdout)
                .lines()
                .map(|s| s.to_string())
                .collect();
            let want: Vec<String> = lib["expected_node_output"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert_eq!(got, want, "{name}: node probe output");
        }
        // Anagama: recorded outcome (err with pinned substring, tripwire).
        let outcome = anagama_syntax::parse_source(&probe);
        let mut anagama_errors: Vec<String> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .cloned()
            .collect();
        let mut ran_output: Option<Vec<String>> = None;
        if anagama_errors.is_empty() {
            match anagama_lower_dyn::lower_dyn(&outcome.module) {
                Ok(m) => {
                    let mut vm = anagama_lower_dyn::DynVm::new(&m)
                        .with_host(Box::new(anagama_host::RealHost::allow_all()))
                        .with_base_dir(dir.clone());
                    match vm.call("main", &[]) {
                        Ok(_) => ran_output = Some(vm.output.clone()),
                        Err(e) => anagama_errors.push(e),
                    }
                }
                Err(es) => anagama_errors.extend(es),
            }
        }
        match lib["expected_anagama"].as_str().unwrap() {
            "err" => {
                let joined = anagama_errors.join("; ");
                for sub in lib["expected_err_substrings"].as_array().unwrap() {
                    let sub = sub.as_str().unwrap();
                    assert!(
                        joined.contains(sub),
                        "{name}: expected anagama err containing {sub:?}, got {joined:?} (ran={ran_output:?})"
                    );
                }
            }
            "run" => {
                let want: Vec<String> = lib["expected_node_output"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                let got: Option<Vec<String>> = ran_output.as_ref().map(|lines| {
                    lines
                        .iter()
                        .flat_map(|line| line.split('\n').map(|s| s.to_string()))
                        .collect()
                });
                assert_eq!(
                    got,
                    Some(want),
                    "{name}: anagama run output (errors: {anagama_errors:?})"
                );
            }
            // PAH61: a lib that now runs but diverges from Node. The exact
            // anagama output is pinned (tripwire in both directions): a
            // change to it fails, and matching Node fails so the entry is
            // flipped to "run" when the divergence is fixed.
            "diff" => {
                let got: Vec<String> = lib["expected_anagama_output"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                let flat: Option<Vec<String>> = ran_output.as_ref().map(|lines| {
                    lines
                        .iter()
                        .flat_map(|line| line.split('\n').map(|s| s.to_string()))
                        .collect()
                });
                assert_eq!(
                    flat,
                    Some(got),
                    "{name}: recorded divergence changed (errors: {anagama_errors:?})"
                );
                let node: Vec<String> = lib["expected_node_output"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                assert_ne!(
                    flat,
                    Some(node),
                    "{name}: divergence fixed - flip expected_anagama to run"
                );
            }
            other => panic!("{name}: unknown expected_anagama {other}"),
        }
    }
}
