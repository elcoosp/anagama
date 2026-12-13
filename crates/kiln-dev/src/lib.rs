//! `kiln-dev` sketch (ADR-32 seed): a resident-session indirection table
//! over compiled generations. `patch` compiles a new generation and
//! re-points only the changed functions' slots — untouched functions keep
//! running their previous generation's code, exactly the ADR-32 shape
//! (per-function slots swapped at a safepoint; here: between calls).
//!
//! Correctness gate: patched session output must equal a fresh-compile
//! session output on the same sources (differential test below).

use kiln_cg::{Backend as _, CompiledFn, Scalar};
use kiln_lir::LirModule;
use std::collections::HashMap;

pub struct DevSession {
    generations: Vec<Box<dyn CompiledFn>>,
    current: HashMap<String, usize>,
}

impl DevSession {
    pub fn new(lir: &LirModule) -> Result<Self, String> {
        let compiled = kiln_cg_clif::ClifBackend.compile(lir)?;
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
        let compiled = kiln_cg_clif::ClifBackend.compile(lir)?;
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
        kiln_driver::compile_source(src).unwrap().lir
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
