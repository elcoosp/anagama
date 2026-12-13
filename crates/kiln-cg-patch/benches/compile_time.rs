use kiln_cg::Backend as _;
use std::sync::OnceLock;

fn fib_lir() -> kiln_lir::LirModule {
    let src = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nconsole.log(fib(25));\n";
    let out = kiln_syntax::parse_source(src);
    let resolved = kiln_types::from_syntax(&out.module, "bench");
    let tir = kiln_lower::lower_module(&out.module, &resolved).unwrap();
    kiln_lir::lower_module(&tir).unwrap()
}

#[divan::bench]
fn stencil_compile_fib() -> usize {
    static M: OnceLock<kiln_lir::LirModule> = OnceLock::new();
    let m = M.get_or_init(fib_lir);
    kiln_cg_patch::register_host(
        "kiln_print_num",
        kiln_cg_clif::host::kiln_print_num as *const () as usize,
    );
    kiln_cg_patch::register_host(
        "kiln_print_bool",
        kiln_cg_clif::host::kiln_print_bool as *const () as usize,
    );
    kiln_cg_patch::register_host(
        "kiln_print_str",
        kiln_cg_clif::host::kiln_print_str as *const () as usize,
    );
    let (us, c) = kiln_cg_patch::compile_time_us(m).unwrap();
    us as usize + c.names().len()
}

#[divan::bench]
fn cranelift_compile_fib() -> usize {
    static M: OnceLock<kiln_lir::LirModule> = OnceLock::new();
    let m = M.get_or_init(fib_lir);
    let t0 = std::time::Instant::now();
    let c = kiln_cg_clif::ClifBackend.compile(m).unwrap();
    t0.elapsed().as_micros() as usize + c.names().len()
}

fn main() {
    divan::main();
}
