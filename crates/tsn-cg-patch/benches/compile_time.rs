use std::sync::OnceLock;
use tsn_cg::Backend as _;

fn fib_lir() -> tsn_lir::LirModule {
    let src = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nconsole.log(fib(25));\n";
    let out = tsn_syntax::parse_source(src);
    let resolved = tsn_types::from_syntax(&out.module, "bench");
    let tir = tsn_lower::lower_module(&out.module, &resolved).unwrap();
    tsn_lir::lower_module(&tir).unwrap()
}

#[divan::bench]
fn stencil_compile_fib() -> usize {
    static M: OnceLock<tsn_lir::LirModule> = OnceLock::new();
    let m = M.get_or_init(fib_lir);
    tsn_cg_patch::register_host(
        "tsn_print_num",
        tsn_cg_clif::host::tsn_print_num as *const () as usize,
    );
    tsn_cg_patch::register_host(
        "tsn_print_bool",
        tsn_cg_clif::host::tsn_print_bool as *const () as usize,
    );
    tsn_cg_patch::register_host(
        "tsn_print_str",
        tsn_cg_clif::host::tsn_print_str as *const () as usize,
    );
    let (us, c) = tsn_cg_patch::compile_time_us(m).unwrap();
    us as usize + c.names().len()
}

#[divan::bench]
fn cranelift_compile_fib() -> usize {
    static M: OnceLock<tsn_lir::LirModule> = OnceLock::new();
    let m = M.get_or_init(fib_lir);
    let t0 = std::time::Instant::now();
    let c = tsn_cg_clif::ClifBackend.compile(m).unwrap();
    t0.elapsed().as_micros() as usize + c.names().len()
}

fn main() {
    divan::main();
}
