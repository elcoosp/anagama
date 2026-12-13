use kiln_cg::{Backend as _, Scalar};
use std::sync::OnceLock;

fn fib_lir() -> kiln_lir::LirModule {
    let src = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nconsole.log(fib(25));\n";
    kiln_driver::compile_source(src).unwrap().lir
}

#[divan::bench]
fn opt_pass_fib() -> usize {
    static M: OnceLock<kiln_lir::LirModule> = OnceLock::new();
    let m = M.get_or_init(fib_lir);
    let (_, stats) = kiln_opt::optimize_module(m);
    stats.insts_after
}

#[divan::bench]
fn fib_clif_unoptimized() -> f64 {
    static M: OnceLock<kiln_lir::LirModule> = OnceLock::new();
    static C: OnceLock<std::sync::Mutex<Box<dyn kiln_cg::CompiledFn>>> = OnceLock::new();
    let m = M.get_or_init(fib_lir);
    let c = C.get_or_init(|| std::sync::Mutex::new(kiln_cg_clif::ClifBackend.compile(m).unwrap()));
    match c.lock().unwrap().call("fib", &[Scalar::F64(25.0)]).unwrap() {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

#[divan::bench]
fn fib_clif_optimized() -> f64 {
    static C: OnceLock<std::sync::Mutex<Box<dyn kiln_cg::CompiledFn>>> = OnceLock::new();
    let c = C.get_or_init(|| {
        let (opt, _) = kiln_opt::optimize_module(&fib_lir());
        std::sync::Mutex::new(kiln_cg_clif::ClifBackend.compile(&opt).unwrap())
    });
    match c.lock().unwrap().call("fib", &[Scalar::F64(25.0)]).unwrap() {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

fn main() {
    divan::main();
}
