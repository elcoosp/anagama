//! `anagama-types`: TypeOracle trait + tsgo subprocess adapter (ADR-31).
//! Consumes *resolved* types only (serialized dump from `tsgo` declaration emit);
//! never re-evaluates type-level computation. Syntax fallback is recorded, never silent.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedSig {
    pub params: Vec<String>,
    pub ret: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedTypes {
    /// e.g. "tsgo-7.0.2" or "syntax-fallback:<reason>"
    pub source: String,
    pub functions: BTreeMap<String, ResolvedSig>,
    pub diagnostics: Vec<String>,
}

impl ResolvedTypes {
    pub fn to_bytes(&self) -> Vec<u8> {
        postcard::to_allocvec(self).expect("ResolvedTypes postcard")
    }
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        postcard::from_bytes(b).map_err(|e| e.to_string())
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("ResolvedTypes json")
    }
}

pub trait TypeOracle {
    fn resolved_types(
        &self,
        source: &str,
        module: &anagama_syntax::SyntaxModule,
    ) -> Result<ResolvedTypes, String>;
}

/// Oracle from explicit syntax annotations only (ADR-30 surface).
pub struct SyntaxOracle;

impl TypeOracle for SyntaxOracle {
    fn resolved_types(
        &self,
        _source: &str,
        module: &anagama_syntax::SyntaxModule,
    ) -> Result<ResolvedTypes, String> {
        Ok(from_syntax(module, "syntax-fallback:no-tsgo-binary"))
    }
}

pub fn from_syntax(module: &anagama_syntax::SyntaxModule, source: &str) -> ResolvedTypes {
    let mut functions = BTreeMap::new();
    for f in &module.functions {
        functions.insert(
            f.name.clone(),
            ResolvedSig {
                params: f
                    .params
                    .iter()
                    .map(|(_, t)| {
                        t.as_ref()
                            .map(|x| x.to_string())
                            .unwrap_or_else(|| "any".into())
                    })
                    .collect(),
                ret: f
                    .ret
                    .as_ref()
                    .map(|x| x.to_string())
                    .unwrap_or_else(|| "any".into()),
            },
        );
    }
    ResolvedTypes {
        source: source.into(),
        functions,
        diagnostics: Vec::new(),
    }
}

/// Real tsgo adapter: runs the TypeScript 7 native binary, emits declarations,
/// parses them into a serialized resolved-type dump.
pub struct TsgoOracle {
    pub binary: std::path::PathBuf,
}

impl TsgoOracle {
    pub fn find() -> Option<Self> {
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(p) = std::env::var("ANAGAMA_TSGO") {
            candidates.push(p.into());
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(root) = exe.ancestors().nth(3)
        {
            candidates.push(root.join("tools/tsgo-dist/lib/tsc"));
        }
        candidates.push(std::path::PathBuf::from("tools/tsgo-dist/lib/tsc"));
        candidates.push(std::path::PathBuf::from("tsgo"));
        candidates.push(std::path::PathBuf::from("tsc"));
        for c in candidates {
            if which(&c) {
                return Some(Self { binary: c });
            }
        }
        None
    }
    pub fn version(&self) -> String {
        let out = Command::new(&self.binary).arg("--version").output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_string(),
            Err(e) => format!("unknown ({e})"),
        }
    }
}

fn which(p: &std::path::Path) -> bool {
    if p.components().count() > 1 {
        return p.exists();
    }
    // bare name: rely on PATH probe via `command -v` semantics (spawn --version cheap-fail is fine too)
    std::env::var_os("PATH").map(|path| {
        std::env::split_paths(&path).any(|d| {
            let f = d.join(p);
            f.exists()
        })
    }) == Some(true)
}

impl TypeOracle for TsgoOracle {
    fn resolved_types(
        &self,
        source: &str,
        module: &anagama_syntax::SyntaxModule,
    ) -> Result<ResolvedTypes, String> {
        let ver = self.version();
        let tag = format!("tsgo-{}", ver.strip_prefix("Version ").unwrap_or(&ver));
        let dir = std::env::temp_dir().join(format!(
            "anagama-oracle-{}-{}",
            std::process::id(),
            anagama_syntax::fnv1a_hex(source.as_bytes())
        ));
        let outdir = dir.join("out");
        std::fs::create_dir_all(&outdir).map_err(|e| e.to_string())?;
        let file = dir.join("module.ts");
        std::fs::write(&file, source).map_err(|e| e.to_string())?;
        let output = Command::new(&self.binary)
            .arg(&file)
            .args(["--declaration", "--emitDeclarationOnly", "--outDir"])
            .arg(&outdir)
            .args([
                "--module",
                "commonjs",
                "--target",
                "es2022",
                "--strict",
                "--skipLibCheck",
                "--pretty",
                "false",
            ])
            .output()
            .map_err(|e| format!("tsgo spawn failed: {e}"))?;
        let mut diagnostics: Vec<String> = Vec::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if !line.trim().is_empty() {
                diagnostics.push(line.to_string());
            }
        }
        for line in String::from_utf8_lossy(&output.stderr).lines() {
            if !line.trim().is_empty() {
                diagnostics.push(line.to_string());
            }
        }
        let dts = outdir.join("module.d.ts");
        let text = match std::fs::read_to_string(&dts) {
            Ok(t) => t,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                // Fall back honestly: record reason, use syntax surface.
                let mut r = from_syntax(module, &format!("{tag}-failed:{e}"));
                r.diagnostics = diagnostics;
                return Ok(r);
            }
        };
        let _ = std::fs::remove_dir_all(&dir);
        let functions = parse_dts(&text);
        if functions.is_empty() && !module.functions.is_empty() {
            let mut r = from_syntax(module, &format!("{tag}-empty-dump"));
            r.diagnostics = diagnostics;
            return Ok(r);
        }
        Ok(ResolvedTypes {
            source: tag,
            functions,
            diagnostics,
        })
    }
}

/// Parse `export declare function name(a: T, b: U): R;` lines from declaration emit.
pub fn parse_dts(text: &str) -> BTreeMap<String, ResolvedSig> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim().trim_end_matches(';');
        let Some(rest) = line.strip_prefix("export declare function ") else {
            continue;
        };
        let Some(open) = rest.find('(') else { continue };
        let name = rest[..open].trim().to_string();
        let Some(close) = rest.rfind(')') else {
            continue;
        };
        let params_str = &rest[open + 1..close];
        let ret = rest[close + 1..]
            .trim()
            .trim_start_matches(':')
            .trim()
            .to_string();
        let mut params = Vec::new();
        if !params_str.trim().is_empty() {
            for part in split_top_level(params_str) {
                let ty = part
                    .split_once(':')
                    .map(|(_, t)| t.trim().to_string())
                    .unwrap_or_else(|| "any".into());
                params.push(ty);
            }
        }
        map.insert(name, ResolvedSig { params, ret });
    }
    map
}

fn split_top_level(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '{' | '(' | '<' => depth += 1,
            '}' | ')' | '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Preferred oracle: tsgo if its binary is fetchable, else syntax fallback (recorded).
pub fn best_effort(source: &str, module: &anagama_syntax::SyntaxModule) -> ResolvedTypes {
    if std::env::var_os("ANAGAMA_NO_TSGO").is_some() {
        return from_syntax(module, "syntax-fallback:ANAGAMA_NO_TSGO=1");
    }
    match TsgoOracle::find() {
        Some(o) => o
            .resolved_types(source, module)
            .unwrap_or_else(|_| from_syntax(module, "syntax-fallback:tsgo-error")),
        None => from_syntax(module, "syntax-fallback:no-tsgo-binary"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_dts_dump() {
        let dts = "export declare function fib(n: number): number;\nexport declare function g(o: { a: number; b: string }): boolean;\n";
        let m = parse_dts(dts);
        assert_eq!(m["fib"].params, vec!["number"]);
        assert_eq!(m["fib"].ret, "number");
        assert_eq!(m["g"].params.len(), 1);
        assert!(m["g"].params[0].contains("a: number"));
    }
    #[test]
    fn tsgo_adapter_real_or_recorded_fallback() {
        let src = "export function fib(n: number): number { return n; }\n";
        let module = anagama_syntax::parse_source(src).module;
        let r = best_effort(src, &module);
        assert!(!r.source.is_empty());
        assert!(r.functions.contains_key("fib"), "source={}", r.source);
        let bytes = r.to_bytes();
        assert_eq!(ResolvedTypes::from_bytes(&bytes).unwrap(), r);
    }
}
