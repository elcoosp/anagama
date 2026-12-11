//! `tsn-driver`: build/run pipeline for the M1 vertical slice.

pub mod jsemit;
pub mod oxide_seam;

use tsn_cg::{Backend as _, Scalar};

pub struct Pipeline {
    pub syntax: tsn_syntax::SyntaxModule,
    pub resolved: tsn_types::ResolvedTypes,
    pub placements: Vec<tsn_seal::Placement>,
    pub tir: tsn_tir::Module,
    pub lir: tsn_lir::LirModule,
    pub parse_errors: Vec<String>,
    pub semantic_diagnostics: Vec<String>,
}

pub fn compile_source(source: &str) -> Result<Pipeline, Vec<String>> {
    let outcome = tsn_syntax::parse_source(source);
    let mut errors: Vec<String> = outcome.errors.clone();
    let resolved = tsn_types::best_effort(source, &outcome.module);
    let placements = tsn_seal::classify(&outcome.module);
    let tir = match tsn_lower::lower_module(&outcome.module, &resolved) {
        Ok(m) => m,
        Err(e) => {
            errors.extend(e);
            return Err(errors);
        }
    };
    if let Err(e) = tsn_tir::validate(&tir) {
        errors.extend(e);
    }
    let lir = match tsn_lir::lower_module(&tir) {
        Ok(m) => m,
        Err(e) => {
            errors.extend(e);
            return Err(errors);
        }
    };
    if let Err(e) = tsn_lir::validate(&lir) {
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

pub fn run_t0(
    p: &Pipeline,
    entry: &str,
    args: &[tsn_interp::Value],
) -> Result<(tsn_interp::Value, Vec<String>), String> {
    run_t0_with_host(p, entry, args, None)
}

pub fn run_t0_with_host(
    p: &Pipeline,
    entry: &str,
    args: &[tsn_interp::Value],
    host: Option<Box<dyn tsn_host::Host>>,
) -> Result<(tsn_interp::Value, Vec<String>), String> {
    let vm = tsn_interp::Vm::new(&p.tir);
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
    host: Option<Box<dyn tsn_host::Host>>,
) -> Result<(i64, Vec<String>), String> {
    let vm = tsn_lir::RefVm::new(&p.lir);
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

pub fn compile_clif(p: &Pipeline) -> Result<Box<dyn tsn_cg::CompiledFn>, String> {
    let backend = tsn_cg_clif::ClifBackend;
    backend.compile(&p.lir)
}

/// Run entry through Cranelift; printed output goes to stdout (host fns).
pub fn call_clif(
    compiled: &mut dyn tsn_cg::CompiledFn,
    entry: &str,
    args: &[Scalar],
) -> Result<Scalar, String> {
    compiled.call(entry, args)
}

pub fn value_to_scalar(v: &tsn_interp::Value) -> Scalar {
    match v {
        tsn_interp::Value::Num(n) => Scalar::F64(*n),
        tsn_interp::Value::Bool(b) => Scalar::I64(if *b { 1 } else { 0 }),
        tsn_interp::Value::Str(s) => Scalar::Ptr(tsn_cg_clif::host::make_string(s)),
        _ => Scalar::Void,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hello_t0_lir_clif_identical() {
        let src = "console.log(\"hello, kiln\");\nconsole.log(6 * 7);\n";
        let p = compile_source(src).unwrap();
        let (_, l0) = run_t0(&p, "main", &[]).unwrap();
        let (_, l1) = run_lir_ref(&p, "main", &[]).unwrap();
        assert_eq!(l0, l1);
        assert_eq!(l0, vec!["hello, kiln", "42"]);
        let mut c = compile_clif(&p).unwrap();
        let _ = c.call("main", &[]).unwrap();
    }
}
