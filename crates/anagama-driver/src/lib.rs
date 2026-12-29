//! `anagama-driver`: the compiler pipeline and `anagama` CLI surface.
//!
//! [`compile_source`] parses TypeScript with Oxc, resolves types, places each
//! function on the seal ladder, and lowers to TIR and LIR. The compiled
//! [`Pipeline`] can be executed by the T0 oracle, the LIR reference
//! interpreter, or the Cranelift backend; the `anagama` binary exposes those
//! stages as `run`, `build`, and `explain`.

pub mod jsemit;
pub mod oxide_seam;
pub mod sourcemap;

use anagama_cg::{Backend as _, Scalar};

pub struct Pipeline {
    pub syntax: anagama_syntax::SyntaxModule,
    pub resolved: anagama_types::ResolvedTypes,
    pub placements: Vec<anagama_seal::Placement>,
    pub tir: anagama_tir::Module,
    pub lir: anagama_lir::LirModule,
    pub parse_errors: Vec<String>,
    pub semantic_diagnostics: Vec<String>,
}

pub fn compile_source(source: &str) -> Result<Pipeline, Vec<String>> {
    // The sealed/LIR pipeline cannot lower the iterator-protocol for-of,
    // so it keeps the legacy index-loop desugar (PAH51).
    let outcome =
        anagama_syntax::parse_source_with_for_of(source, anagama_syntax::ForOfLowering::IndexLoop);
    let mut errors: Vec<String> = outcome.errors.clone();
    let resolved = anagama_types::best_effort(source, &outcome.module);
    let placements = anagama_seal::classify(&outcome.module);
    let tir = match anagama_lower::lower_module(&outcome.module, &resolved) {
        Ok(m) => m,
        Err(e) => {
            errors.extend(e);
            return Err(errors);
        }
    };
    if let Err(e) = anagama_tir::validate(&tir) {
        errors.extend(e);
    }
    let lir = match anagama_lir::lower_module(&tir) {
        Ok(m) => m,
        Err(e) => {
            errors.extend(e);
            return Err(errors);
        }
    };
    if let Err(e) = anagama_lir::validate(&lir) {
        errors.extend(e);
    }
    if errors.is_empty() {
        Ok(Pipeline {
            syntax: outcome.module,
            resolved,
            placements,
            tir,
            lir,
            parse_errors: outcome.errors,
            semantic_diagnostics: outcome.semantic_diagnostics,
        })
    } else {
        Err(errors)
    }
}

/// Parse/type/lower to TIR only. The T0 oracle executes TIR, so it must
/// not inherit LIR-representation limits (Batch PAH48).
pub fn compile_tir_source(source: &str) -> Result<anagama_tir::Module, Vec<String>> {
    // T0 drives for-of through its native iterator ops (it has no
    // Symbol/method-call surface); other tiers keep their own desugar.
    let outcome = anagama_syntax::parse_source_with_for_of(
        source,
        anagama_syntax::ForOfLowering::NativeProtocol,
    );
    let mut errors: Vec<String> = outcome.errors.clone();
    let resolved = anagama_types::best_effort(source, &outcome.module);
    let tir = match anagama_lower::lower_module(&outcome.module, &resolved) {
        Ok(m) => m,
        Err(e) => {
            errors.extend(e);
            return Err(errors);
        }
    };
    if let Err(e) = anagama_tir::validate(&tir) {
        errors.extend(e);
    }
    if errors.is_empty() {
        Ok(tir)
    } else {
        Err(errors)
    }
}

pub fn run_t0(
    p: &Pipeline,
    entry: &str,
    args: &[anagama_interp::Value],
) -> Result<(anagama_interp::Value, Vec<String>), String> {
    run_t0_with_host(p, entry, args, None)
}

pub fn run_t0_with_host(
    p: &Pipeline,
    entry: &str,
    args: &[anagama_interp::Value],
    host: Option<Box<dyn anagama_host::Host>>,
) -> Result<(anagama_interp::Value, Vec<String>), String> {
    run_t0_module(&p.tir, entry, args, host)
}

pub fn run_t0_module(
    module: &anagama_tir::Module,
    entry: &str,
    args: &[anagama_interp::Value],
    host: Option<Box<dyn anagama_host::Host>>,
) -> Result<(anagama_interp::Value, Vec<String>), String> {
    let vm = anagama_interp::Vm::new(module);
    let mut vm = match host {
        Some(h) => vm.with_host(h),
        None => vm,
    };
    let v = vm.call(entry, args)?;
    Ok((v, vm.output))
}

pub fn run_lir_ref(p: &Pipeline, entry: &str, args: &[i64]) -> Result<(i64, Vec<String>), String> {
    run_lir_ref_with_host(p, entry, args, None)
}

pub fn run_lir_ref_with_host(
    p: &Pipeline,
    entry: &str,
    args: &[i64],
    host: Option<Box<dyn anagama_host::Host>>,
) -> Result<(i64, Vec<String>), String> {
    let vm = anagama_lir::RefVm::new(&p.lir);
    let mut vm = match host {
        Some(h) => vm.with_host(h),
        None => vm,
    };
    let v = vm.call(entry, args)?;
    let mut lines = std::mem::take(&mut vm.output);
    if !vm.line_is_empty() {
        lines.push(vm.take_line());
    }
    Ok((v, lines))
}

pub fn compile_clif(p: &Pipeline) -> Result<Box<dyn anagama_cg::CompiledFn>, String> {
    let backend = anagama_cg_clif::ClifBackend;
    backend.compile(&p.lir)
}

/// Run entry through Cranelift; printed output goes to stdout (host fns).
pub fn call_clif(
    compiled: &mut dyn anagama_cg::CompiledFn,
    entry: &str,
    args: &[Scalar],
) -> Result<Scalar, String> {
    compiled.call(entry, args)
}

pub fn value_to_scalar(v: &anagama_interp::Value) -> Scalar {
    match v {
        anagama_interp::Value::Num(n) => Scalar::F64(*n),
        anagama_interp::Value::Bool(b) => Scalar::I64(if *b { 1 } else { 0 }),
        anagama_interp::Value::Str(s) => Scalar::Ptr(anagama_cg_clif::host::make_string(s)),
        _ => Scalar::Void,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hello_t0_lir_clif_identical() {
        let src = "console.log(\"hello, anagama\");\nconsole.log(6 * 7);\n";
        let p = compile_source(src).unwrap();
        let (_, l0) = run_t0(&p, "main", &[]).unwrap();
        let (_, l1) = run_lir_ref(&p, "main", &[]).unwrap();
        assert_eq!(l0, l1);
        assert_eq!(l0, vec!["hello, anagama", "42"]);
        let mut c = compile_clif(&p).unwrap();
        let _ = c.call("main", &[]).unwrap();
    }
}
