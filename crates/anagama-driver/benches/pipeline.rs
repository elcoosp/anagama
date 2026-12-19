use anagama_cg::Scalar;
use anagama_driver::{Pipeline, compile_clif, compile_source};
use std::sync::OnceLock;

fn fib_pipeline() -> &'static Pipeline {
    static P: OnceLock<Pipeline> = OnceLock::new();
    P.get_or_init(|| {
        compile_source("export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nexport function bench(): number { return fib(25); }\n").unwrap()
    })
}

fn clif_of(p: &Pipeline) -> Box<dyn anagama_cg::CompiledFn> {
    compile_clif(p).unwrap()
}

static CLIF_CACHE: OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, Box<dyn anagama_cg::CompiledFn>>>,
> = OnceLock::new();

fn call_cached(key: &str, p: &Pipeline, entry: &str, args: &[Scalar]) -> Scalar {
    let cache = CLIF_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut guard = cache.lock().unwrap();
    let compiled = guard.entry(key.to_string()).or_insert_with(|| clif_of(p));
    compiled.call(entry, args).unwrap()
}

#[divan::bench]
fn fib_t0() -> f64 {
    let p = fib_pipeline();
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}

#[divan::bench]
fn fib_clif() -> f64 {
    let p = fib_pipeline();
    match call_cached("fib", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

const NBODY_SRC: &str = "export type Body = {x: number, y: number, vx: number, vy: number};\nexport function bench(): number { const b: Body = {x: 1, y: 2, vx: 0.1, vy: 0.2}; let s: number = 0; for (let i: number = 0; i < 20000; i++) { b.x = b.x + b.vx; b.y = b.y + b.vy; s = s + b.x * b.y; } return s; }\n";
#[divan::bench]
fn nbody_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(NBODY_SRC).unwrap())
    };
    match call_cached("nbody", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn nbody_t0() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(NBODY_SRC).unwrap())
    };
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}

const FIELD_SRC: &str = "export type P = {x: number, y: number};\nexport function bench(): number { const p: P = {x: 3, y: 4}; let s: number = 0; for (let i: number = 0; i < 100000; i++) { s = s + p.x + p.y; } return s; }\n";
#[divan::bench]
fn field_access_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(FIELD_SRC).unwrap())
    };
    match call_cached("field_access", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

const DISPATCH_SRC: &str = "export type A = {kind: string, x: number};\nexport type B = {kind: string, y: number};\nexport type S = A | B;\nexport function bench(): number { let s: number = 0; for (let i: number = 0; i < 20000; i++) { const a: S = {kind: \"a\", x: 3}; s = s + area(a); const b: S = {kind: \"b\", y: 4}; s = s + area(b); } return s; }\nexport function area(s: S): number { if (s.kind === \"a\") { return s.x * s.x; } return s.y * 3; }\n";
#[divan::bench]
fn interface_dispatch_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(DISPATCH_SRC).unwrap())
    };
    match call_cached("interface_dispatch", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

const UNION_SRC: &str = "export type U = {kind: string, v: number} | {kind: string, w: number};\nexport function bench(): number { let s: number = 0; for (let i: number = 0; i < 50000; i++) { const u: U = {kind: \"a\", v: i % 7}; if (u.kind === \"a\") { s = s + u.v; } else { s = s + u.w; } } return s; }\n";
#[divan::bench]
fn union_match_t0() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(UNION_SRC).unwrap())
    };
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}
#[divan::bench]
fn union_match_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(UNION_SRC).unwrap())
    };
    match call_cached("union_match", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

const ARRAY_SRC: &str = "export function bench(): number { const xs: number[] = [1, 2, 3, 4, 5, 6, 7, 8]; let s: number = 0; for (let r: number = 0; r < 2000; r++) { for (let i: number = 0; i < xs.length; i++) { s = s + xs[i] * i; } } return s; }\n";
#[divan::bench]
fn array_loop_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(ARRAY_SRC).unwrap())
    };
    match call_cached("array_loop", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn array_loop_t0() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(ARRAY_SRC).unwrap())
    };
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}

const STRING_SRC: &str = "export function bench(): number { let s: string = \"\"; for (let i: number = 0; i < 2000; i++) { s = s + \"ab\"; } return s.length; }\n";
#[divan::bench]
fn string_build_t0() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(STRING_SRC).unwrap())
    };
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}
#[divan::bench]
fn string_build_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(STRING_SRC).unwrap())
    };
    match call_cached("string_build", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

fn json_src() -> String {
    let fields: Vec<String> = (0..100).map(|i| format!("f{i}: number")).collect();
    let obj: Vec<String> = (0..100).map(|i| format!("\"f{i}\": {i}")).collect();
    let terms: Vec<String> = (0..100).map(|i| format!("o.f{i}")).collect();
    format!(
        "export function sum100(s: string): number {{ const o = JSON.parse(s) as {{ {} }}; return {}; }}\nexport function bench(): number {{ return sum100(\"{{{}}}\"); }}\n",
        fields.join(", "),
        terms.join(" + "),
        obj.join(", ").replace('"', "\\\"")
    )
}

#[divan::bench]
fn json_decode_100_t0() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<String> = OnceLock::new();
        let _ = P.get_or_init(json_src);
        static PP: OnceLock<Pipeline> = OnceLock::new();
        PP.get_or_init(|| compile_source(&json_src()).unwrap())
    };
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}

#[divan::bench]
fn json_decode_100_clif() -> f64 {
    let p: &'static Pipeline = {
        static PP: OnceLock<Pipeline> = OnceLock::new();
        PP.get_or_init(|| compile_source(&json_src()).unwrap())
    };
    match call_cached("json_decode_100", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

fn main() {
    divan::main();
}

// --- Row 3 dispatch variants (TS-level models behind the same LIR pipeline) ---
const DIRECT_SRC: &str = "export function area_a(x: number): number { return x * x; }\nexport function area_b(x: number): number { return x * 3; }\nexport function bench(): number { let s: number = 0; for (let i: number = 0; i < 20000; i++) { s = s + area_a(3); s = s + area_b(4); } return s; }\n";
#[divan::bench]
fn dispatch_direct_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(DIRECT_SRC).unwrap())
    };
    match call_cached("dispatch_direct", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

const WITNESS_SRC: &str = "export type W = {wid: number, x: number};\nexport function apply(w: W): number { if (w.wid == 0) { return w.x * w.x; } return w.x * 3; }\nexport function bench(): number { let s: number = 0; for (let i: number = 0; i < 20000; i++) { if (i % 2 == 0) { const w: W = {wid: 0, x: 3}; s = s + apply(w); } else { const w: W = {wid: 1, x: 4}; s = s + apply(w); } } return s; }\n";
#[divan::bench]
fn dispatch_witness_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(WITNESS_SRC).unwrap())
    };
    match call_cached("dispatch_witness", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn dispatch_witness_t0() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(WITNESS_SRC).unwrap())
    };
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}

const EXISTENTIAL_SRC: &str = "export type E = {wid: number, x: number, y: number};\nexport function applye(e: E): number { if (e.wid == 0) { return e.x * e.x; } return e.y * 3; }\nexport function bench(): number { let s: number = 0; for (let i: number = 0; i < 20000; i++) { const e: E = {wid: i % 2, x: 3, y: 4}; s = s + applye(e); } return s; }\n";
#[divan::bench]
fn dispatch_existential_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(EXISTENTIAL_SRC).unwrap())
    };
    match call_cached("dispatch_existential", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}

// --- Public wedge (Q1): schema-directed decode INTO a reused sealed layout ---
const WEDGE_SRC: &str = "export type Rec = {a: number, b: number, c: number};\nexport function handleOne(s: string, o: Rec): number { decodeInto(s, o); return o.a + o.b + o.c; }\nexport function bench(): number { const scratch: Rec = {a: 0, b: 0, c: 0}; let s: number = 0; for (let i: number = 0; i < 20000; i++) { s = s + handleOne(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"c\\\":3}\", scratch); } return s; }\n";
#[divan::bench]
fn json_decode_into_clif() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(WEDGE_SRC).unwrap())
    };
    match call_cached("wedge_into", p, "bench", &[]) {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn json_decode_into_t0() -> f64 {
    let p: &'static Pipeline = {
        static P: OnceLock<Pipeline> = OnceLock::new();
        P.get_or_init(|| compile_source(WEDGE_SRC).unwrap())
    };
    let (v, _) = anagama_driver::run_t0(p, "bench", &[]).unwrap();
    if let anagama_interp::Value::Num(n) = v {
        n
    } else {
        -1.0
    }
}

// --- True witness dispatch via CALL_INDIRECT (LIR-level, witness_demo) ---
fn witness_module() -> &'static anagama_lir::LirModule {
    static M: OnceLock<anagama_lir::LirModule> = OnceLock::new();
    M.get_or_init(anagama_lir::witness_demo::witness_module)
}
fn witness_clif() -> std::sync::MutexGuard<'static, Box<dyn anagama_cg::CompiledFn>> {
    static C: OnceLock<std::sync::Mutex<Box<dyn anagama_cg::CompiledFn>>> = OnceLock::new();
    C.get_or_init(|| {
        std::sync::Mutex::new(
            <anagama_cg_clif::ClifBackend as anagama_cg::Backend>::compile(
                &anagama_cg_clif::ClifBackend,
                witness_module(),
            )
            .unwrap(),
        )
    })
    .lock()
    .unwrap()
}
#[divan::bench]
fn witness_direct_clif() -> f64 {
    match witness_clif().call("bench_direct", &[]).unwrap() {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn witness_table_clif() -> f64 {
    match witness_clif().call("bench_witness", &[]).unwrap() {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn witness_existential_clif() -> f64 {
    match witness_clif().call("bench_existential", &[]).unwrap() {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn witness_table_patch() -> f64 {
    static C: OnceLock<std::sync::Mutex<Box<dyn anagama_cg::CompiledFn>>> = OnceLock::new();
    let c = C.get_or_init(|| {
        anagama_cg_patch::register_host(
            "anagama_alloc_arr",
            anagama_cg_clif::host::anagama_alloc_arr as *const () as usize,
        );
        anagama_cg_patch::register_host(
            "anagama_array_oob",
            anagama_cg_clif::host::anagama_array_oob as *const () as usize,
        );
        anagama_cg_patch::register_host(
            "anagama_alloc_obj",
            anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
        );
        anagama_cg_patch::register_host(
            "anagama_rem_f",
            anagama_cg_clif::host::anagama_rem_f as *const () as usize,
        );
        std::sync::Mutex::new(
            <anagama_cg_patch::PatchBackend as anagama_cg::Backend>::compile(
                &anagama_cg_patch::PatchBackend,
                witness_module(),
            )
            .unwrap(),
        )
    });
    match c.lock().unwrap().call("bench_witness", &[]).unwrap() {
        Scalar::F64(n) => n,
        _ => -1.0,
    }
}
#[divan::bench]
fn witness_table_refvm() -> f64 {
    let m = witness_module();
    let mut vm = anagama_lir::RefVm::new(m);
    let r = vm.call("bench_witness", &[]).unwrap();
    f64::from_bits(r as u64)
}
