//! anagama side of the oxide `NativeCompiler` seam (spec v0.2 §V2-C01, verified
//! 2026-12-11 against oxide `crates/compiler/src/native/mod.rs` — see
//! docs/oxide-seam-verification.md for drift findings).
//!
//! The seam is string-in/string-out by design (each side pins its own oxc).
//! This adapter mirrors the oxide trait shape with anagama-owned types; the
//! oxide-side thin adapter (in oxide, per ARCHITECTURE §1.3) maps between
//! the two struct sets and registers this backend via
//! `NativeRegistry::register`.

use crate::jsemit;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Generate {
    Dom,
    Ssr,
}

#[derive(Debug)]
pub struct CompileRequest<'a> {
    pub path: &'a Path,
    pub source: &'a str,
    pub generate: Generate,
    pub dev: bool,
}

#[derive(Default, Debug)]
pub struct CompileOutput {
    pub js: String,
    pub css: Option<String>,
    pub warnings: Vec<String>,
    pub source_map: Option<String>,
}

pub struct AnagamaNativeServer;

pub const HEALTH_FIXTURE_NAME: &str = "fib.ts";
pub const HEALTH_FIXTURE_SRC: &str = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\nconsole.log(fib(10));\n";

impl AnagamaNativeServer {
    /// Oxide drift D-1: oxide `Framework::as_str` spellings are
    /// react/vue/svelte/solid only. "server" is the anagama spelling; the
    /// oxide-side adapter must register with this exact string (pick()
    /// keys on framework equality), ideally after oxide adds a server
    /// framework spelling upstream.
    pub fn framework(&self) -> &'static str {
        "server"
    }
    pub fn id(&self) -> &'static str {
        "anagama-native-server"
    }
    /// D40-shaped CAS version: oxide folds `native:{id}@{version}`; our
    /// fn-digest extension (ADR-25 `anagama:{digest}@{version}`) is not in
    /// oxide — drift D-2, see verification doc.
    pub fn version(&self) -> String {
        format!("anagama-{}+oxc0.162.0+tsgo7.0.2", env!("CARGO_PKG_VERSION"))
    }
    pub fn handles(&self, ext: &str) -> bool {
        matches!(ext, "ts" | "tsx" | "mts" | "cts")
    }
    pub fn health_fixture(&self) -> (&'static str, &'static str) {
        (HEALTH_FIXTURE_NAME, HEALTH_FIXTURE_SRC)
    }
    /// Health probe with oxide semantics: fixture must compile to
    /// non-empty JS. Unhealthy backends are skipped under Auto and
    /// refused under Native (CMP-NAT-001) by the oxide registry.
    pub fn healthy(&self) -> bool {
        let (name, src) = self.health_fixture();
        let req = CompileRequest {
            path: Path::new(name),
            source: src,
            generate: Generate::Ssr,
            dev: false,
        };
        self.compile(&req)
            .map(|o| !o.js.is_empty())
            .unwrap_or(false)
    }
    pub fn compile(&self, req: &CompileRequest<'_>) -> Result<CompileOutput, String> {
        let outcome = anagama_syntax::parse_source_with_path(req.source, req.path);
        if !outcome.errors.is_empty() {
            return Err(outcome.errors.join("; "));
        }
        if jsemit::contains_type_cast(&outcome.module) {
            return Err(format!(
                "anagama: {}: guarded boundary (`as` cast / JSON schema cast) has no JS-emit guard yet; use `anagama compile` for native tiers",
                req.path.display()
            ));
        }
        // Full pipeline validation (lowering must succeed) before emit:
        // a source we cannot lower must not silently emit JS.
        let resolved = anagama_types::from_syntax(&outcome.module, "oxide-seam");
        anagama_lower::lower_module(&outcome.module, &resolved).map_err(|e| e.join("; "))?;
        let js = jsemit::emit_module(&outcome.module);
        Ok(CompileOutput {
            js,
            css: None,
            warnings: outcome.semantic_diagnostics.to_vec(),
            source_map: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(src: &'a str) -> CompileRequest<'a> {
        CompileRequest {
            path: Path::new("x.ts"),
            source: src,
            generate: Generate::Ssr,
            dev: false,
        }
    }

    #[test]
    fn compiles_fib_to_js() {
        let b = AnagamaNativeServer;
        assert!(b.handles("ts") && b.handles("mts") && !b.handles("vue"));
        let out = b.compile(&req(HEALTH_FIXTURE_SRC)).unwrap();
        assert!(out.js.contains("function fib"), "{}", out.js);
        assert!(
            !out.js.contains(": number"),
            "types must be erased: {}",
            out.js
        );
        assert!(b.healthy());
        // Emitted JS must actually run (Node oracle, skipped when absent).
        let node_ok = std::process::Command::new("sh")
            .args(["-c", "command -v node"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if node_ok {
            let f = std::env::temp_dir().join(format!("anagama-jsemit-{}.mjs", std::process::id()));
            std::fs::write(&f, &out.js).unwrap();
            let run = std::process::Command::new("node").arg(&f).output().unwrap();
            let _ = std::fs::remove_file(&f);
            assert!(
                run.status.success(),
                "node: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "55");
        }
    }

    #[test]
    fn refuses_guarded_casts() {
        let b = AnagamaNativeServer;
        let src = "export function d(s: string): number { const o = JSON.parse(s) as {a: number}; return o.a; }\n";
        let err = b.compile(&req(src)).unwrap_err();
        assert!(err.contains("guarded boundary"), "{err}");
    }
}
