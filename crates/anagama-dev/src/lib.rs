//! `anagama-dev` sketch (ADR-32 seed): a resident-session indirection table
//! over compiled generations. `patch` compiles a new generation and
//! re-points only the changed functions' slots — untouched functions keep
//! running their previous generation's code, exactly the ADR-32 shape
//! (per-function slots swapped at a safepoint; here: between calls).
//!
//! Correctness gate: patched session output must equal a fresh-compile
//! session output on the same sources (differential test below).

use anagama_cg::{Backend as _, CompiledFn, Scalar};
use anagama_lir::LirModule;
use std::collections::HashMap;

pub struct DevSession {
    generations: Vec<Box<dyn CompiledFn>>,
    current: HashMap<String, usize>,
}

impl DevSession {
    pub fn new(lir: &LirModule) -> Result<Self, String> {
        let compiled = anagama_cg_clif::ClifBackend.compile(lir)?;
        let mut current = HashMap::new();
        for name in compiled.names() {
            current.insert(name, 0);
        }
        Ok(Self {
            generations: vec![compiled],
            current,
        })
    }

    /// Compile a new generation from `lir` and re-point only `changed`
    /// function slots at it. Returns the generation index.
    pub fn patch(&mut self, lir: &LirModule, changed: &[&str]) -> Result<usize, String> {
        let compiled = anagama_cg_clif::ClifBackend.compile(lir)?;
        let gen_idx = self.generations.len();
        for name in changed {
            if !self.current.contains_key(*name) {
                return Err(format!("patch: unknown function {name}"));
            }
            self.current.insert((*name).to_string(), gen_idx);
        }
        self.generations.push(compiled);
        Ok(gen_idx)
    }

    pub fn call(&mut self, name: &str, args: &[Scalar]) -> Result<Scalar, String> {
        let gen_idx = self
            .current
            .get(name)
            .ok_or_else(|| format!("no function {name}"))?;
        self.generations[*gen_idx].call(name, args)
    }

    pub fn generation_of(&self, name: &str) -> Option<usize> {
        self.current.get(name).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lir_of(src: &str) -> LirModule {
        anagama_driver::compile_source(src).unwrap().lir
    }

    #[test]
    fn patch_latency_measured() {
        // Batch FP wedge (b) measurement: edit -> patched latency
        // of DevSession::patch (compile new generation + slot
        // swap) over repeated one-function edits. Asserts the
        // <=100ms target with orders of magnitude of headroom on
        // this host class (tiny functions compile in tens of
        // microseconds); prints the median for the record.
        let v1 = "export function fa(n: number): number { return n + 1; }\nexport function fb(n: number): number { return n * 2; }\n";
        let mut s = DevSession::new(&lir_of(v1)).unwrap();
        let mut samples = Vec::new();
        for i in 0..21 {
            let v2 = format!(
                "export function fa(n: number): number {{ return n + 1; }}\nexport function fb(n: number): number {{ return n * {} + {i}; }}\n",
                i + 2
            );
            let lir = lir_of(&v2);
            let t0 = std::time::Instant::now();
            s.patch(&lir, &["fb"]).unwrap();
            samples.push(t0.elapsed().as_micros() as u64);
            assert_eq!(
                s.call("fb", &[Scalar::F64(10.0)]).unwrap(),
                Scalar::F64(10.0 * (i as f64 + 2.0) + i as f64),
                "patched output at edit {i}"
            );
        }
        samples.sort_unstable();
        let median = samples[samples.len() / 2];
        eprintln!("live-patch median latency: {median}us (samples={samples:?})");
        assert!(
            median < 100_000,
            "edit->patched median {median}us exceeds 100ms target"
        );
    }

    #[test]
    fn patch_matches_fresh_compile() {
        let v1 = "export function fa(n: number): number { return n + 1; }\nexport function fb(n: number): number { return n * 2; }\n";
        let v2 = "export function fa(n: number): number { return n + 1; }\nexport function fb(n: number): number { return n * 3; }\n";
        let mut s = DevSession::new(&lir_of(v1)).unwrap();
        assert_eq!(
            s.call("fb", &[Scalar::F64(10.0)]).unwrap(),
            Scalar::F64(20.0)
        );
        let gen_idx = s.patch(&lir_of(v2), &["fb"]).unwrap();
        assert_eq!(s.generation_of("fb"), Some(gen_idx));
        assert_eq!(
            s.generation_of("fa"),
            Some(0),
            "untouched fn stays on gen 0"
        );
        assert_eq!(
            s.call("fb", &[Scalar::F64(10.0)]).unwrap(),
            Scalar::F64(30.0)
        );
        assert_eq!(
            s.call("fa", &[Scalar::F64(10.0)]).unwrap(),
            Scalar::F64(11.0)
        );
        // Differential: patched session == fresh v2 session.
        let mut fresh = DevSession::new(&lir_of(v2)).unwrap();
        for f in ["fa", "fb"] {
            assert_eq!(
                s.call(f, &[Scalar::F64(7.0)]).unwrap(),
                fresh.call(f, &[Scalar::F64(7.0)]).unwrap(),
                "{f}"
            );
        }
    }
}
