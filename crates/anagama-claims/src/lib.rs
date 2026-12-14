//! `anagama-claims`: `anagama explain` v0 boundary/fallback ledger + doc-claim markers
//! + LEDGER wiring (ADR-18).

use anagama_tir::{Module as TirModule, Op};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub function: String,
    pub kind: String,
    pub detail: String,
    pub rung: String,
}

/// Boundary/fallback ledger for `anagama explain`: one row per trust-boundary
/// crossing or fallback in the lowered TIR, annotated with its ladder rung.
pub fn explain(
    module: &TirModule,
    placements: &[anagama_seal::Placement],
    oracle_source: &str,
) -> Vec<LedgerEntry> {
    let mut out = Vec::new();
    out.push(LedgerEntry {
        function: "*".into(),
        kind: "type-oracle".into(),
        detail: format!("resolved types via {oracle_source}"),
        rung: "-".into(),
    });
    let rung_of = |name: &str| -> String {
        placements
            .iter()
            .find(|p| p.function == name)
            .map(|p| p.rung.label().to_string())
            .unwrap_or_else(|| "?".into())
    };
    for f in &module.functions {
        let rung = rung_of(&f.name);
        for cert in anagama_tir::certificates(f) {
            out.push(LedgerEntry {
                function: f.name.clone(),
                kind: "certificate".into(),
                detail: cert,
                rung: rung.clone(),
            });
        }
        for b in &f.blocks {
            for inst in &b.insts {
                let entry = match &inst.op {
                    Op::Guard { kind, .. } => Some(LedgerEntry {
                        function: f.name.clone(),
                        kind: "guard".into(),
                        detail: format!("runtime {kind} guard at trust boundary"),
                        rung: rung.clone(),
                    }),
                    Op::JsonParse { shape, .. } => Some(LedgerEntry {
                        function: f.name.clone(),
                        kind: "json-schema-decode".into(),
                        detail: format!("schema-directed decode into shape {shape}"),
                        rung: rung.clone(),
                    }),
                    Op::Print { .. } => Some(LedgerEntry {
                        function: f.name.clone(),
                        kind: "host-io".into(),
                        detail: "console.log (host boundary)".into(),
                        rung: rung.clone(),
                    }),
                    _ => None,
                };
                if let Some(e) = entry {
                    out.push(e);
                }
            }
        }
    }
    for p in placements {
        for g in &p.guards {
            out.push(LedgerEntry {
                function: p.function.clone(),
                kind: format!("seal-guard:{}", g.kind),
                detail: g.detail.clone(),
                rung: p.rung.label().into(),
            });
        }
    }
    out
}

pub fn render_explain(entries: &[LedgerEntry]) -> String {
    let mut s = String::from("anagama explain (boundary/fallback ledger)\n");
    for e in entries {
        s.push_str(&format!(
            "[{}] {}\t{}\t{}\n",
            e.rung, e.function, e.kind, e.detail
        ));
    }
    s
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    pub name: String,
    pub value: serde_json::Value,
    pub unit: String,
    /// Source naming where the number comes from (code constant / test / bench artifact).
    pub source: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ledger {
    pub toolchain: serde_json::Value,
    pub deps: serde_json::Value,
    pub tsgo: serde_json::Value,
    pub claims: Vec<Claim>,
    pub perf: serde_json::Value,
    pub compile_time: serde_json::Value,
    pub differential: serde_json::Value,
    pub measured_and_not_kept: Vec<serde_json::Value>,
}

impl Ledger {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }
    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| e.to_string())
    }
    /// ADR-18: every claim names its source; drift check enumerated, not fail-fast.
    pub fn verify(&self) -> Vec<String> {
        let mut errs = Vec::new();
        for c in &self.claims {
            if c.name.is_empty() {
                errs.push("unnamed claim".into());
            }
            if c.source.is_empty() {
                errs.push(format!("claim {} has no source marker", c.name));
            }
            if c.source.starts_with("test:")
                || c.source.starts_with("bench:")
                || c.source.starts_with("measure:")
            {
                // named measuring artifact: ok
            } else if c.source.contains('/') && std::path::Path::new(&c.source).exists() {
                // in-repo artifact: ok
            } else if c.source.starts_with("manual:") {
                // explicit manual measurement record in LEDGER: ok
            } else {
                errs.push(format!("claim {} source '{}' is not a test:/bench:/measure:/manual: marker or existing path", c.name, c.source));
            }
        }
        errs
    }
}

/// Doc-claim markers: lines carrying `CLAIM(name=value)` must have a ledger entry.
pub fn scan_doc_claims(markdown: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in markdown.lines() {
        let mut rest = line;
        while let Some(i) = rest.find("CLAIM(") {
            let after = &rest[i + 6..];
            if let Some(j) = after.find(')') {
                let inside = &after[..j];
                if let Some((n, v)) = inside.split_once('=') {
                    out.push((n.trim().to_string(), v.trim().to_string()));
                }
                rest = &after[j..];
            } else {
                break;
            }
        }
    }
    out
}

pub fn check_doc_claims(markdown: &str, ledger: &Ledger) -> Vec<String> {
    let mut errs = Vec::new();
    for (name, _) in scan_doc_claims(markdown) {
        if !ledger.claims.iter().any(|c| c.name == name) {
            errs.push(format!("doc CLAIM({name}=...) has no LEDGER entry"));
        }
    }
    errs
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn doc_claims_and_ledger_verify() {
        let md = "Perf CLAIM(fib25_ms=1.2) measured.\n";
        let mut led = Ledger::default();
        assert_eq!(check_doc_claims(md, &led).len(), 1);
        led.claims.push(Claim {
            name: "fib25_ms".into(),
            value: serde_json::json!(1.2),
            unit: "ms".into(),
            source: "bench:fib".into(),
        });
        assert!(check_doc_claims(md, &led).is_empty());
        assert!(led.verify().is_empty());
        led.claims[0].source = String::new();
        assert!(!led.verify().is_empty());
    }
}
