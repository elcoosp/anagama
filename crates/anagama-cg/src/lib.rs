//! `anagama-cg`: Backend trait + safety-check validator (ADR-11/39).

use anagama_lir::{LTy, LirModule};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scalar {
    F64(f64),
    I64(i64),
    Ptr(i64),
    Void,
}

impl Scalar {
    pub fn ty(&self) -> LTy {
        match self {
            Scalar::F64(_) => LTy::F64,
            Scalar::I64(_) => LTy::I64,
            Scalar::Ptr(_) => LTy::Ptr,
            Scalar::Void => LTy::Void,
        }
    }
    pub fn from_bits(ty: LTy, bits: i64) -> Self {
        match ty {
            LTy::F64 => Scalar::F64(f64::from_bits(bits as u64)),
            LTy::I64 => Scalar::I64(bits),
            LTy::Ptr => Scalar::Ptr(bits),
            LTy::Void => Scalar::Void,
        }
    }
    pub fn to_bits(&self) -> i64 {
        match self {
            Scalar::F64(f) => f.to_bits() as i64,
            Scalar::I64(i) => *i,
            Scalar::Ptr(p) => *p,
            Scalar::Void => 0,
        }
    }
}

pub trait CompiledFn: Send {
    fn call(&mut self, name: &str, args: &[Scalar]) -> Result<Scalar, String>;
    fn names(&self) -> Vec<String>;
}

pub trait Backend {
    fn name(&self) -> &str;
    fn compile(&self, module: &LirModule) -> Result<Box<dyn CompiledFn>, String>;
}

/// ADR-39 (v0): every LIR safety-relevant inst references valid shapes/functions;
/// JsonParse shapes exist; calls are in range. Guards pass through as identity
/// in the reference backend and as host checks in Cranelift.
pub fn validate_safety(m: &LirModule) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    for f in &m.functions {
        for (bi, b) in f.blocks.iter().enumerate() {
            for inst in &b.insts {
                match inst.op {
                    anagama_lir::op::CALL => {
                        if (inst.aux as usize) >= m.functions.len() {
                            errs.push(format!("{} bb{bi}: call aux {} OOB", f.name, inst.aux));
                        }
                    }
                    anagama_lir::op::ALLOC_OBJ => {
                        if (inst.imm as usize) >= m.shapes.len() && !m.shapes.is_empty() {
                            errs.push(format!("{} bb{bi}: alloc shape {} OOB", f.name, inst.imm));
                        }
                    }
                    anagama_lir::op::JSON_PARSE => {
                        if (inst.aux as usize) >= m.shapes.len() {
                            errs.push(format!("{} bb{bi}: json shape {} OOB", f.name, inst.aux));
                        }
                    }
                    anagama_lir::op::LOAD_SLOT | anagama_lir::op::STORE_SLOT => {
                        // bounds-checked host-side by fixed slot allocations in M1 subset
                    }
                    _ => {}
                }
            }
        }
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

/// A/A noise floor helper (ADR-47): median of repeated wall samples.
pub fn median(mut xs: Vec<f64>) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    xs[xs.len() / 2]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerfSample {
    pub bench: String,
    pub median_ms: f64,
    pub samples_ms: Vec<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn median_works() {
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
    }
}
