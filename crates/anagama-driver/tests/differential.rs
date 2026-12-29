//! Exit gate: generated 200-program core subset vs tsc(tsgo)+Node, T0 and Cranelift.

use anagama_cg::Scalar;
use anagama_driver::{compile_clif, compile_source};
use std::process::Command;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 11
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo) as u64)) as i64
    }
}

fn gen_prog(rng: &mut Rng, typed: bool) -> String {
    let (a, b, m, n, step, big) = (
        rng.range(-50, 50),
        rng.range(2, 17),
        rng.range(3, 29),
        rng.range(5, 60),
        rng.range(1, 40),
        rng.range(50, 400),
    );
    let ty = if typed { ": number" } else { "" };
    format!(
        "export function calc(): number {{\n let a{ty} = {a};\n let b{ty} = {b};\n a = a * 3 + b;\n if (a > 10) {{ a = a - b % {m}; }} else {{ a = a + b; }}\n let s{ty} = 0;\n for (let i{ty} = 0; i < {n}; i++) {{ s = s + (i * a) % 97; }}\n while (s > {big}) {{ s = s - {step}; }}\n return a * 1000 + s;\n}}\nconsole.log(calc());\n",
        a = a,
        b = b,
        m = m,
        n = n,
        big = big,
        step = step
    )
}

fn node_path() -> Option<String> {
    let out = Command::new("sh")
        .args(["-c", "command -v node"])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn tsgo_path() -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)?
        .to_path_buf();
    let p = root.join("tools/tsgo-dist/lib/tsc");
    if p.exists() { Some(p) } else { None }
}

#[test]
fn differential_200() {
    unsafe { std::env::set_var("ANAGAMA_NO_TSGO", "1") };
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let node = node_path();
    let tsgo = tsgo_path();
    let dir = std::env::temp_dir().join(format!("anagama-diff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources: Vec<String> = (0..200).map(|_| gen_prog(&mut rng, true)).collect();
    // One batched tsgo invocation for all 200 programs (was 200 spawns).
    let tsgo_ok = tsgo.is_some() && {
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(format!("p{i}.ts")), s).unwrap();
        }
        let files: Vec<String> = (0..200)
            .map(|i| dir.join(format!("p{i}.ts")).to_str().unwrap().to_string())
            .collect();
        let mut cmd = Command::new(tsgo.as_ref().unwrap());
        cmd.args(&files).args([
            "--outDir",
            dir.to_str().unwrap(),
            "--module",
            "commonjs",
            "--target",
            "es2022",
        ]);
        let out = cmd.output().unwrap();
        out.status.success()
    };
    let mut matched = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for (i, ts_src) in sources.iter().enumerate() {
        let ts_src = ts_src.as_str();
        // typed source -> our pipeline (T0 + Cranelift call)
        let p = match compile_source(ts_src) {
            Ok(p) => p,
            Err(e) => {
                failures.push(format!("#{i} compile: {e:?}"));
                continue;
            }
        };
        let (t0v, _) = anagama_driver::run_t0(&p, "calc", &[]).unwrap();
        let t0 = match t0v {
            anagama_interp::Value::Num(n) => n,
            _ => f64::NAN,
        };
        let mut c = compile_clif(&p).unwrap();
        let clif = match c.call("calc", &[]).unwrap() {
            Scalar::F64(n) => n,
            _ => f64::NAN,
        };
        // Node oracle: prefer tsgo-compiled JS, else type-erased twin regenerated with same seed state.
        let node_val: Option<f64> = node.as_ref().map(|node_bin| {
            let js_file = dir.join(format!("p{i}.js"));
            let emit_ok = if tsgo_ok {
                dir.join(format!("p{i}.js")).exists()
            } else {
                // type-erased twin: strip `: number` annotations
                let erased = ts_src.replace(": number", "");
                std::fs::write(&js_file, erased).unwrap();
                true
            };
            if !emit_ok {
                return f64::NAN;
            }
            let out = Command::new(node_bin).arg(&js_file).output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            stdout.parse::<f64>().unwrap_or(f64::NAN)
        });
        let ok = (t0 == clif) && node_val.map(|n| (n - t0).abs() < 1e-9).unwrap_or(true);
        if ok {
            matched += 1;
        } else {
            failures.push(format!(
                "#{i}: t0={t0} clif={clif} node={node_val:?}\n{ts_src}"
            ));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!(
        "differential: {matched}/200 matched (node={}, tsgo={})",
        node.is_some(),
        tsgo.is_some()
    );
    for f in failures.iter().take(5) {
        println!("FAIL {f}");
    }
    assert!(
        matched >= 196,
        "exit gate: >=98% of 200, got {matched}; failures={}",
        failures.len()
    );
}

#[test]
fn map_set_t0_d0_node_parity() {
    // T0 owns a native Map/Set value; D0 models them as objects with the
    // same observable prototype surface. Compare printed output on all
    // three (Node only when it is installed).
    let src = "const helpers = { show(v, k) { console.log(k); console.log(v); } };\n\
               const m = new Map([[\"a\", 1], [\"b\", 2]]);\n\
               m.set(\"c\", 3);\n\
               m.set(\"a\", 9);\n\
               console.log(m.size);\n\
               console.log(m.get(\"a\"));\n\
               console.log(m.get(\"zz\"));\n\
               console.log(m.has(\"b\"));\n\
               console.log(m.delete(\"b\"));\n\
               console.log(m.size);\n\
               for (const [k, v] of m) { console.log(k); console.log(v); }\n\
               for (const k of m.keys()) { console.log(k); }\n\
               for (const v of m.values()) { console.log(v); }\n\
               const dynMap = new Map([[\"z\", 9]]);\n\
               const box = new Map();\n\
               box.set(\"k\", dynMap);\n\
               const ma = box.get(\"k\");\n\
               console.log(ma.size);\n\
               ma.set(\"w\", 10);\n\
               console.log(ma.get(\"w\"));\n\
               console.log(ma.has(\"z\"));\n\
               console.log(ma.delete(\"z\"));\n\
               console.log(ma.size);\n\
               m.forEach(helpers.show);\n\
               console.log(m.clear());\n\
               console.log(m.size);\n\
               const s = new Set([1, 2, 2, 3]);\n\
               s.add(4);\n\
               s.add(1);\n\
               console.log(s.size);\n\
               for (const x of s) { console.log(x); }\n\
               for (const [a, b] of s.entries()) { console.log(a); console.log(b); }\n\
               const dynSet = new Set([1, 2]);\n\
               const sbox = new Map();\n\
               sbox.set(\"s\", dynSet);\n\
               const sa = sbox.get(\"s\");\n\
               sa.add(5);\n\
               console.log(sa.has(5));\n\
               console.log(sa.size);\n\
               s.forEach(helpers.show);\n\
               const spreadMap = new Map([[\"x\", 1], [\"y\", 2]]);\n\
               const pairArr = [...spreadMap];\n\
               console.log(pairArr.length);\n\
               for (const p of pairArr) { console.log(p.length); }\n\
               const spreadSet = new Set([7, 8]);\n\
               const spreadArr = [...spreadSet];\n\
               for (const x of spreadArr) { console.log(x); }\n\
               console.log(String(spreadMap));\n\
               console.log(`${spreadSet}`);\n\
               s.clear();\n\
               console.log(s.size);\n";
    let tir = anagama_driver::compile_tir_source(src).unwrap();
    let (_, t0) = anagama_driver::run_t0_module(&tir, "main", &[], None).unwrap();
    let outcome = anagama_syntax::parse_source(src);
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    let dynm = anagama_lower_dyn::lower_dyn(&outcome.module).unwrap();
    let mut vm = anagama_lower_dyn::DynVm::new(&dynm);
    vm.call("main", &[]).unwrap();
    assert_eq!(t0, vm.output, "T0 vs D0");
    if let Some(node) = node_path() {
        let dir = std::env::temp_dir().join(format!("anagama-mapset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("prog.mjs");
        std::fs::write(&file, src).unwrap();
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let node_out: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(t0, node_out, "T0 vs Node");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn t0_d0_node_dynamic_function_values_parity() {
    // Any-typed function values through locals, params, object fields,
    // array elements, returns, conditions and indirect calls. T0's
    // dynamic lowering must agree with D0 and Node.
    let ts_src = "const f: any = (x: number): number => x + 1;\n\
console.log(f(2));\n\
function apply(cb: any, v: number): any { return cb(v); }\n\
console.log(apply((x: number): number => x + 3, 4));\n\
const o: { f: any } = { f: (x: number): number => x * 2 };\n\
console.log(o.f(5));\n\
o.f = (x: number): number => x * 3;\n\
console.log(o.f(5));\n\
const anyObj: any = {};\n\
anyObj.g = (x: number): number => x - 1;\n\
console.log(anyObj.g(10), anyObj[\"g\"](20));\n\
const arr: any[] = [1, (x: number): number => x + 100];\n\
console.log(arr[1](2));\n\
const dynArr: any = [(x: number): number => x + 7, null];\n\
console.log(dynArr[0](3));\n\
function mk(): any { return (x: number): number => x + 9; }\n\
console.log(mk()(10));\n\
const a: any = mk();\n\
console.log(a(1));\n\
const flag: boolean = true;\n\
const maybe: any = flag ? 5 : (x: number): number => x + 1;\n\
console.log(maybe);\n\
const t2: any = flag ? (x: number): number => x + 1 : 5;\n\
console.log(t2(2));\n\
const z: any = null;\n\
const picked = z || ((x: number): number => x * 4);\n\
console.log(picked(3));\n\
if (picked) { console.log(\"truthy\"); } else { console.log(\"falsy\"); }\n\
const nz: any = null;\n\
if (nz) { console.log(\"truthy\"); } else { console.log(\"falsy\"); }\n\
const u: any | null = (x: number): number => x + 5;\n\
console.log(u(6));\n\
type UF = ((x: number) => number) | number;\n\
const uf: UF = flag ? (x: number): number => x + 1 : 9;\n\
console.log(uf(2));\n\
type MF = ((x: number) => number) | null;\n\
const mf: MF = (x: number): number => x + 2;\n\
console.log(mf === null ? 0 : mf(3));\n";
    let js_src = "const f = (x) => x + 1;\n\
console.log(f(2));\n\
function apply(cb, v) { return cb(v); }\n\
console.log(apply((x) => x + 3, 4));\n\
const o = { f: (x) => x * 2 };\n\
console.log(o.f(5));\n\
o.f = (x) => x * 3;\n\
console.log(o.f(5));\n\
const anyObj = {};\n\
anyObj.g = (x) => x - 1;\n\
console.log(anyObj.g(10), anyObj[\"g\"](20));\n\
const arr = [1, (x) => x + 100];\n\
console.log(arr[1](2));\n\
const dynArr = [(x) => x + 7, null];\n\
console.log(dynArr[0](3));\n\
function mk() { return (x) => x + 9; }\n\
console.log(mk()(10));\n\
const a = mk();\n\
console.log(a(1));\n\
const flag = true;\n\
const maybe = flag ? 5 : (x) => x + 1;\n\
console.log(maybe);\n\
const t2 = flag ? (x) => x + 1 : 5;\n\
console.log(t2(2));\n\
const z = null;\n\
const picked = z || ((x) => x * 4);\n\
console.log(picked(3));\n\
if (picked) { console.log(\"truthy\"); } else { console.log(\"falsy\"); }\n\
const nz = null;\n\
if (nz) { console.log(\"truthy\"); } else { console.log(\"falsy\"); }\n\
const u = (x) => x + 5;\n\
console.log(u(6));\n\
const uf = flag ? (x) => x + 1 : 9;\n\
console.log(uf(2));\n\
const mf = (x) => x + 2;\n\
console.log(mf === null ? 0 : mf(3));\n";
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-dynfn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ts_file = dir.join("prog.ts");
    std::fs::write(&ts_file, ts_src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", ts_file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    let d0 = run_tier("d0");
    assert_eq!(t0, d0, "T0 vs D0");
    if let Some(node) = node_path() {
        let js_file = dir.join("prog.mjs");
        std::fs::write(&js_file, js_src).unwrap();
        let out = Command::new(node).arg(&js_file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout), "T0 vs Node");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_d0_node_dynamic_function_ops_parity() {
    // Arithmetic/relational ops on heterogeneous unions carrying a
    // function, typeof/equality on dynamic function values, optional
    // callback parameters with omitted arguments, and Object.keys over
    // dynamically added fields must agree across T0, D0 and Node.
    let ts_src = "type NF = ((x: number) => number) | number;\n\
const flag: boolean = true;\n\
const y: NF = flag ? 9 : (x: number): number => x + 1;\n\
console.log(y + 1);\n\
console.log(y > 5);\n\
const z: NF = (x: number): number => x + 1;\n\
console.log(z - 1);\n\
console.log(z > 5);\n\
const u: NF = flag ? (x: number): number => x + 1 : 9;\n\
console.log(typeof u);\n\
console.log(z > 5);\n\
const f: any = (x: number): number => x + 1;\n\
const g: any = f;\n\
const h: any = (x: number): number => x + 1;\n\
console.log(typeof f);\n\
console.log(f === g);\n\
console.log(f === h);\n\
function run(cb?: (x: number) => number): number {\n\
  return cb ? cb(4) : -1;\n\
}\n\
console.log(run((x: number): number => x * 2));\n\
console.log(run());\n\
function opt(cb?: (x: number) => number): string { return typeof cb; }\n\
console.log(opt((x: number): number => x));\n\
console.log(opt());\n\
const o: any = { b: 1 };\n\
o.a = 2;\n\
o.c = 3;\n\
console.log(Object.keys(o).join(\",\"));\n\
console.log(Object.keys(o).length, Object.values(o).length, Object.entries(o).length);\n";
    let js_src = "const flag = true;\n\
const y = flag ? 9 : (x) => x + 1;\n\
console.log(y + 1);\n\
console.log(y > 5);\n\
const z = (x) => x + 1;\n\
console.log(z - 1);\n\
console.log(z > 5);\n\
const u = flag ? (x) => x + 1 : 9;\n\
console.log(typeof u);\n\
console.log(z > 5);\n\
const f = (x) => x + 1;\n\
const g = f;\n\
const h = (x) => x + 1;\n\
console.log(typeof f);\n\
console.log(f === g);\n\
console.log(f === h);\n\
function run(cb) {\n\
  return cb ? cb(4) : -1;\n\
}\n\
console.log(run((x) => x * 2));\n\
console.log(run());\n\
function opt(cb) { return typeof cb; }\n\
console.log(opt((x) => x));\n\
console.log(opt());\n\
const o = { b: 1 };\n\
o.a = 2;\n\
o.c = 3;\n\
console.log(Object.keys(o).join(\",\"));\n\
console.log(Object.keys(o).length, Object.values(o).length, Object.entries(o).length);\n";
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-dynfnops-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ts_file = dir.join("prog.ts");
    std::fs::write(&ts_file, ts_src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", ts_file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    let d0 = run_tier("d0");
    assert_eq!(t0, d0, "T0 vs D0");
    if let Some(node) = node_path() {
        let js_file = dir.join("prog.mjs");
        std::fs::write(&js_file, js_src).unwrap();
        let out = Command::new(node).arg(&js_file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout), "T0 vs Node");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_d0_node_dynamic_loose_equality_any_and_collection_keys_parity() {
    // Loose equality on dynamic/union values, raw Any slots holding
    // non-numeric values, and Object.keys/values/entries over direct
    // array/collection receivers must agree across T0, D0 and Node.
    let ts_src = "const a: any = 1;\n\
const b: any = \"1\";\n\
const t: any = true;\n\
const n: any = null;\n\
const u: any = undefined;\n\
console.log(a == b, a != b, a === b, t == a, n == u, n == 0, u == 0);\n\
const arr: any = [1, 2];\n\
console.log(arr == \"1,2\");\n\
const obj: any = { x: 1 };\n\
console.log(obj == obj, obj == { x: 1 });\n\
const s: any = \"hi\";\n\
console.log(s + \"!\", s + 1, s > 3, s * 2, s - 1, +s, -s);\n\
const numStr: any = \"6\";\n\
console.log(numStr * 2, numStr > 5, -numStr, +numStr);\n\
const xs = [10, 20];\n\
console.log(Object.keys(xs).join(\",\"), Object.values(xs).join(\",\"), Object.entries(xs).join(\"|\"));\n\
const ms = new Map();\n\
console.log(Object.keys(ms).length, Object.values(ms).length, Object.entries(ms).length);\n";
    let js_src = "const a = 1;\n\
const b = \"1\";\n\
const t = true;\n\
const n = null;\n\
const u = undefined;\n\
console.log(a == b, a != b, a === b, t == a, n == u, n == 0, u == 0);\n\
const arr = [1, 2];\n\
console.log(arr == \"1,2\");\n\
const obj = { x: 1 };\n\
console.log(obj == obj, obj == { x: 1 });\n\
const s = \"hi\";\n\
console.log(s + \"!\", s + 1, s > 3, s * 2, s - 1, +s, -s);\n\
const numStr = \"6\";\n\
console.log(numStr * 2, numStr > 5, -numStr, +numStr);\n\
const xs = [10, 20];\n\
console.log(Object.keys(xs).join(\",\"), Object.values(xs).join(\",\"), Object.entries(xs).join(\"|\"));\n\
const ms = new Map();\n\
console.log(Object.keys(ms).length, Object.values(ms).length, Object.entries(ms).length);\n";
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-dynanyloose-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ts_file = dir.join("prog.ts");
    std::fs::write(&ts_file, ts_src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", ts_file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    let d0 = run_tier("d0");
    assert_eq!(t0, d0, "T0 vs D0");
    if let Some(node) = node_path() {
        let js_file = dir.join("prog.mjs");
        std::fs::write(&js_file, js_src).unwrap();
        let out = Command::new(node).arg(&js_file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout), "T0 vs Node");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_node_function_to_string_addition_parity() {
    // Function-to-string coercion in addition uses the original source
    // slice (D0 still has the generic "function" placeholder).
    let ts_src = "const f = (x) => x + 1;\n\
const g: any = f;\n\
console.log(f + \"!\", \"pre:\" + g, g + 1);\n";
    let js_src = "const f = (x) => x + 1;\n\
const g = f;\n\
console.log(f + \"!\", \"pre:\" + g, g + 1);\n";
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-fnstr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ts_file = dir.join("prog.ts");
    std::fs::write(&ts_file, ts_src).unwrap();
    let out = Command::new(bin)
        .args(["run", ts_file.to_str().unwrap(), "--tier", "t0"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "--tier t0: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let t0 = String::from_utf8_lossy(&out.stdout).into_owned();
    if let Some(node) = node_path() {
        let js_file = dir.join("prog.mjs");
        std::fs::write(&js_file, js_src).unwrap();
        let out = Command::new(node).arg(&js_file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout), "T0 vs Node");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hello_binary_both_tiers() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let file = format!("{}/examples/ts/hello.ts", env!("CARGO_MANIFEST_DIR"));
    let run = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", &file, "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert_eq!(run("t0"), run("clif"));
    assert_eq!(run("t0"), "hello, anagama\n42\n");
}

#[test]
fn d0_exports_conditions_follow_source_order() {
    // Node's PACKAGE_TARGET_RESOLVE tries condition keys in source
    // order: `default` listed first beats `require` (verified with
    // node: prints "def", then "cjs" once the keys are reversed).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-exports-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    std::fs::write(dir.join("main.ts"), "console.log(require('pkg'));\n").unwrap();
    std::fs::write(
        dir.join("node_modules/pkg/def.js"),
        "module.exports = 'def';",
    )
    .unwrap();
    std::fs::write(
        dir.join("node_modules/pkg/cjs.js"),
        "module.exports = 'cjs';",
    )
    .unwrap();
    let run = |exports: &str| -> String {
        std::fs::write(
            dir.join("node_modules/pkg/package.json"),
            format!(r#"{{"name":"pkg","exports":{{".":{exports}}}}}"#),
        )
        .unwrap();
        let out = Command::new(bin)
            .args(["run", dir.join("main.ts").to_str().unwrap(), "--tier", "d0"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "d0: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert_eq!(
        run(r#"{"default":"./def.js","require":"./cjs.js"}"#),
        "def\n"
    );
    assert_eq!(
        run(r#"{"require":"./cjs.js","default":"./def.js"}"#),
        "cjs\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn array_store_oob_tiers() {
    // D6: one message everywhere. Interpreted tiers (t0/lir) surface
    // it as an Err (exit 1); CG tiers abort through the shared host
    // (exit 3).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-oob-store-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const a: number[] = [1, 2, 3];\na[9] = 5;\nconsole.log(a[0]);\n",
    )
    .unwrap();
    let msg = "array index 9 out of bounds (len 3)";
    for (tier, code) in [("t0", 1), ("lir", 1), ("clif", 3), ("patch", 3)] {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(code),
            "tier {tier} exit: stderr={stderr}"
        );
        assert!(stderr.contains(msg), "tier {tier} stderr: {stderr}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn native_link_hello() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let file = format!("{}/examples/ts/hello.ts", env!("CARGO_MANIFEST_DIR"));
    let outdir = std::env::temp_dir().join(format!("anagama-native-test-{}", std::process::id()));
    let out = Command::new(bin)
        .args([
            "build",
            &file,
            "--out",
            outdir.to_str().unwrap(),
            "--native",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "build --native: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let exe = outdir.join("hello");
    let run = Command::new(&exe).output().unwrap();
    assert!(
        run.status.success(),
        "binary: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "hello, anagama\n42\n");
    let _ = std::fs::remove_dir_all(&outdir);
}

#[test]
fn wasm_artifact_hello() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let file = format!("{}/examples/ts/hello.ts", env!("CARGO_MANIFEST_DIR"));
    let outdir = std::env::temp_dir().join(format!("anagama-wasm-test-{}", std::process::id()));
    let out = Command::new(bin)
        .args(["build", &file, "--out", outdir.to_str().unwrap(), "--wasm"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "build --wasm: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(outdir.join("hello.wasm")).unwrap();
    assert!(
        bytes.len() > 100,
        "wasm artifact too small: {} bytes",
        bytes.len()
    );
    assert_eq!(&bytes[..4], b"\0asm", "wasm magic");
    assert_eq!(&bytes[4..8], [1, 0, 0, 0], "wasm version");
    let _ = std::fs::remove_dir_all(&outdir);
}

#[cfg(feature = "wasm-e2e")]
#[test]
fn wasm_artifact_executes_under_wasmtime() {
    use std::sync::{Arc, Mutex};
    let bin = env!("CARGO_BIN_EXE_anagama");
    let file = format!("{}/examples/ts/hello.ts", env!("CARGO_MANIFEST_DIR"));
    let outdir = std::env::temp_dir().join(format!("anagama-wasm-exec-{}", std::process::id()));
    let out = Command::new(bin)
        .args(["build", &file, "--out", outdir.to_str().unwrap(), "--wasm"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(outdir.join("hello.wasm")).unwrap();
    let _ = std::fs::remove_dir_all(&outdir);

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes).unwrap();
    let printed: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let mut linker = wasmtime::Linker::new(&engine);
    {
        let p = printed.clone();
        linker
            .func_wrap("anagama", "anagama_print_num", move |x: f64| {
                p.lock().unwrap().push_str(&anagama_lir::fmt_num(x));
            })
            .unwrap();
    }
    {
        let p = printed.clone();
        linker
            .func_wrap(
                "anagama",
                "anagama_print_str",
                move |mut caller: wasmtime::Caller<'_, Arc<Mutex<String>>>, ptr: i32| {
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let data = mem.data(&caller);
                    let len = i64::from_le_bytes(
                        data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                    ) as usize;
                    let s =
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned();
                    p.lock().unwrap().push_str(&s);
                },
            )
            .unwrap();
    }
    let mut store = wasmtime::Store::new(&engine, printed.clone());
    let instance = linker.instantiate(&mut store, &module).unwrap();
    let main = instance
        .get_typed_func::<(), ()>(&mut store, "main")
        .unwrap();
    main.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "hello, anagama\n42\n");
}

#[cfg(feature = "wasm-e2e")]
struct WasmHarness {
    bump: u32,
    out: std::sync::Arc<std::sync::Mutex<String>>,
}

#[cfg(feature = "wasm-e2e")]
#[test]
fn d1_executes_on_wasm() {
    use std::sync::{Arc, Mutex};
    fn d1_wasm(src: &str) -> (Vec<u8>, Arc<Mutex<String>>) {
        // D1/LIR keeps the legacy index-loop for-of desugar (PAH51).
        let out =
            anagama_syntax::parse_source_with_for_of(src, anagama_syntax::ForOfLowering::IndexLoop);
        let dynm = anagama_lower_dyn::lower_dyn(&out.module).unwrap();
        let lir = anagama_lower_dyn::d1::lower_dyn_to_lir(&dynm).unwrap();
        let bytes = anagama_cg_patch::compile_wasm(&lir).unwrap();
        (bytes, Arc::new(Mutex::new(String::new())))
    }
    fn instantiate(
        bytes: &[u8],
        printed: Arc<Mutex<String>>,
    ) -> (wasmtime::Store<WasmHarness>, wasmtime::Instance) {
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        {
            let p = printed.clone();
            linker
                .func_wrap("anagama", "anagama_print_num", move |x: f64| {
                    p.lock().unwrap().push_str(&anagama_lir::fmt_num(x));
                })
                .unwrap();
        }
        {
            let p = printed.clone();
            linker
                .func_wrap("anagama", "anagama_print_bool", move |x: i32| {
                    p.lock()
                        .unwrap()
                        .push_str(if x != 0 { "true" } else { "false" });
                })
                .unwrap();
        }
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_obj",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, n: i32| -> i32 {
                    let ptr = caller.data().bump;
                    caller.data_mut().bump += (n as u32) * 8;
                    ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_print_str",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32| {
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let data = mem.data(&caller);
                    let len = i64::from_le_bytes(
                        data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                    ) as usize;
                    let s =
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned();
                    caller.data().out.lock().unwrap().push_str(&s);
                },
            )
            .unwrap();
        {
            let p = printed.clone();
            linker
                .func_wrap("anagama", "anagama_print_obj", move |_ptr: i32| {
                    p.lock().unwrap().push_str("[object Object]");
                })
                .unwrap();
        }
        linker
            .func_wrap("anagama", "anagama_load_global", |packed: i64| -> i64 {
                anagama_cg_clif::host::anagama_load_global(packed)
            })
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_store_global",
                |packed: i64, bits: i64| {
                    anagama_cg_clif::host::anagama_store_global(packed, bits);
                },
            )
            .unwrap();
        linker
            .func_wrap("anagama", "anagama_load_global_f64", |packed: i64| -> f64 {
                anagama_cg_clif::host::anagama_load_global_f64(packed)
            })
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_store_global_f64",
                |packed: i64, v: f64| {
                    anagama_cg_clif::host::anagama_store_global_f64(packed, v);
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_json_escape_str",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32| -> i32 {
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let data = mem.data(&caller);
                    let len = i64::from_le_bytes(
                        data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                    ) as usize;
                    let s =
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned();
                    let text = anagama_lir::json_escape(&s);
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_str_concat",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, a: i32, b: i32| -> i32 {
                    let read = |caller: &mut wasmtime::Caller<'_, WasmHarness>, ptr: i32| {
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let data = mem.data(&*caller);
                        let len = i64::from_le_bytes(
                            data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                        ) as usize;
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned()
                    };
                    let text = format!("{}{}", read(&mut caller, a), read(&mut caller, b));
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_str_eq",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, a: i32, b: i32| -> i32 {
                    let read = |caller: &mut wasmtime::Caller<'_, WasmHarness>, ptr: i32| {
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let data = mem.data(&*caller);
                        let len = i64::from_le_bytes(
                            data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                        ) as usize;
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned()
                    };
                    (read(&mut caller, a) == read(&mut caller, b)) as i32
                },
            )
            .unwrap();
        // String-method imports (upper/lower/trim/includes/slice).
        for mname in ["anagama_str_upper", "anagama_str_lower", "anagama_str_trim"] {
            let kind = mname;
            linker
                .func_wrap(
                    "anagama",
                    mname,
                    move |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32| -> i32 {
                        let text = {
                            let mem = caller
                                .get_export("memory")
                                .and_then(|e| e.into_memory())
                                .expect("exported memory");
                            let data = mem.data(&caller);
                            let len = i64::from_le_bytes(
                                data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                            ) as usize;
                            String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                                .into_owned()
                        };
                        let out_text = match kind {
                            "anagama_str_upper" => text.to_uppercase(),
                            "anagama_str_lower" => text.to_lowercase(),
                            _ => text.trim().to_string(),
                        };
                        let out_ptr = caller.data().bump;
                        caller.data_mut().bump += 8 + out_text.len() as u32;
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let mut buf = (out_text.len() as i64).to_le_bytes().to_vec();
                        buf.extend_from_slice(out_text.as_bytes());
                        mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                        out_ptr as i32
                    },
                )
                .unwrap();
        }
        linker
            .func_wrap(
                "anagama",
                "anagama_str_includes",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, a: i32, b: i32| -> i32 {
                    let read = |caller: &mut wasmtime::Caller<'_, WasmHarness>, ptr: i32| {
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let data = mem.data(&*caller);
                        let len = i64::from_le_bytes(
                            data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                        ) as usize;
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned()
                    };
                    (read(&mut caller, a).contains(&read(&mut caller, b))) as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_str_slice",
                |mut caller: wasmtime::Caller<'_, WasmHarness>,
                 ptr: i32,
                 start: i64,
                 end: i64|
                 -> i32 {
                    let text = {
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let data = mem.data(&caller);
                        let len = i64::from_le_bytes(
                            data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                        ) as usize;
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned()
                    };
                    let chars: Vec<char> = text.chars().collect();
                    let len = chars.len() as i64;
                    let norm = |v: i64| -> usize {
                        let v = if v < 0 { len + v } else { v };
                        v.clamp(0, len) as usize
                    };
                    let lo = norm(start);
                    let hi = if end == i64::MAX {
                        len as usize
                    } else {
                        norm(end)
                    };
                    let out_text = if lo >= hi {
                        String::new()
                    } else {
                        chars[lo..hi].iter().collect()
                    };
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + out_text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (out_text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(out_text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_guard_check",
                |ptr: i64, kind: i64| -> i64 {
                    anagama_cg_clif::host::anagama_guard_check(ptr, kind)
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_print_phibool",
                |caller: wasmtime::Caller<'_, WasmHarness>, flag: i64, elem: f64| {
                    let s = if flag == 0 {
                        "undefined".to_string()
                    } else if flag == 2 {
                        if elem != 0.0 && !elem.is_nan() {
                            "true".to_string()
                        } else {
                            "false".to_string()
                        }
                    } else {
                        anagama_lir::fmt_num(elem)
                    };
                    caller.data().out.lock().unwrap().push_str(&s);
                    caller.data().out.lock().unwrap().push('\n');
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_typeof_arridx",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, flag: i64, code: i64| -> i32 {
                    let out_text = if flag == 0 {
                        "undefined"
                    } else if flag == 2 {
                        "boolean"
                    } else {
                        match code {
                            0 => "number",
                            1 => "boolean",
                            2 => "string",
                            _ => "object",
                        }
                    };
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + out_text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (out_text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(out_text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_bool_to_str",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, n: i64| -> i32 {
                    let out_text = if n != 0 { "true" } else { "false" };
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + out_text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (out_text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(out_text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_num_to_str",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, n: f64| -> i32 {
                    let out_text = if n == n.trunc() && n.abs() < 1e15 {
                        format!("{}", n as i64)
                    } else {
                        format!("{n}")
                    };
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + out_text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (out_text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(out_text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_int_to_str",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, n: i64| -> i32 {
                    let out_text = n.to_string();
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + out_text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (out_text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(out_text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_print_arr",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32, kind: i64| {
                    let text = {
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let data = mem.data(&caller);
                        fn fmt_arr(data: &[u8], ptr: usize, kind: i64) -> String {
                            let rd = |off: usize| -> i64 {
                                i64::from_le_bytes(data[off..off + 8].try_into().unwrap())
                            };
                            let len = rd(ptr) as usize;
                            let level = kind & 7;
                            let rest = kind >> 3;
                            (0..len)
                                .map(|i| {
                                    let v = rd(ptr + 8 + i * 8);
                                    match level {
                                        4 => fmt_arr(data, v as usize, rest),
                                        1 => {
                                            if v != 0 {
                                                "true".to_string()
                                            } else {
                                                "false".to_string()
                                            }
                                        }
                                        2 => {
                                            let l = rd(v as usize) as usize;
                                            String::from_utf8_lossy(
                                                &data[v as usize + 8..v as usize + 8 + l],
                                            )
                                            .into_owned()
                                        }
                                        3 => "[object Object]".to_string(),
                                        6 if v == 0x7ff8_0000_0000_0001i64 => {
                                            "undefined".to_string()
                                        }
                                        _ => anagama_lir::fmt_num(f64::from_bits(v as u64)),
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join(",")
                        }
                        fmt_arr(data, ptr as usize, kind)
                    };
                    caller.data().out.lock().unwrap().push_str(&text);
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_str_char_at",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32, idx: i64| -> i32 {
                    let text = {
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let data = mem.data(&caller);
                        let len = i64::from_le_bytes(
                            data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                        ) as usize;
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned()
                    };
                    let out_text = if idx < 0 {
                        "undefined".to_string()
                    } else {
                        text.chars()
                            .nth(idx as usize)
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "undefined".to_string())
                    };
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + out_text.len() as u32;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    let mut buf = (out_text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(out_text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_utf16_len",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32| -> i64 {
                    let text = {
                        let mem = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .expect("exported memory");
                        let data = mem.data(&caller);
                        let len = i64::from_le_bytes(
                            data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                        ) as usize;
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned()
                    };
                    text.chars().map(char::len_utf16).sum::<usize>() as i64
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_arr",
                |mut caller: wasmtime::Caller<'_, WasmHarness>, n: i32| -> i32 {
                    let need = (n as u32) * 8 + 8;
                    let ptr = caller.data().bump;
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    while ptr + need > mem.data_size(&caller) as u32 {
                        mem.grow(&mut caller, 1).expect("grow memory");
                    }
                    caller.data_mut().bump += need;
                    // Length header at [ptr] (wasm array layout contract).
                    let mem = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .expect("exported memory");
                    mem.write(&mut caller, ptr as usize, &(n as i64).to_le_bytes())
                        .unwrap();
                    ptr as i32
                },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(
            &engine,
            WasmHarness {
                bump: 8192,
                out: printed,
            },
        );
        let instance = linker.instantiate(&mut store, &module).unwrap();
        (store, instance)
    }

    // Numeric kernel: D1 fib on wasm.
    let (bytes, printed) =
        d1_wasm("function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n");
    let (mut store, instance) = instantiate(&bytes, printed);
    let fib = instance
        .get_typed_func::<f64, f64>(&mut store, "fib")
        .unwrap();
    assert_eq!(fib.call(&mut store, 20.0).unwrap(), 6765.0);

    // String/bool print slice on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { let s = \"hi\"; console.log(s); console.log(true); console.log(6 * 7); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "hi\ntrue\n42\n");

    // String indexing slice on wasm (STR_CHAR_AT import).
    let (bytes, printed) =
        d1_wasm("function f() { const s = \"route\"; console.log(s[0]); console.log(s[9]); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "r\nundefined\n");

    // String concat/eq slice on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const s = \"ab\" + \"cd\"; console.log(s); console.log(s === \"abcd\"); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "abcd\ntrue\n");

    // ArrayNew/ArrayLen slice on wasm (ALLOC_ARR + ARR_LEN memory ops).
    let (bytes, printed) =
        d1_wasm("function f() { const a = [10, 20, 30]; console.log(a.length); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "3\n");

    // String-method slice on wasm (STR_UPPER/LOWER/TRIM/INCLUDES/SLICE).
    let (bytes, printed) = d1_wasm(
        "function f() { const s = \"  Route  \"; console.log(s.trim().toLowerCase()); console.log(s.trim().includes(\"out\")); console.log(s.slice(2, 6)); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "route\ntrue\nRout\n");

    // B3 print-only checked array get on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20, 30]; console.log(a[0]); console.log(a[3]); console.log(a[0 - 1]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(
        printed.lock().unwrap().as_str(),
        "10\nundefined\nundefined\n"
    );

    // String-element checked get on wasm (ArrStr).
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [\"hi\", \"yo\"]; console.log(a[1]); console.log(a[2]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "yo\nundefined\n");

    // Array-of-objects whole print on wasm: PRINT_ARR aux kind chain
    // with Obj leaf (level code 3) through the harness formatter.
    let (bytes, printed) =
        d1_wasm("function f() { const a = [{x: 1}, {x: 2}]; console.log(a); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(
        printed.lock().unwrap().as_str(),
        "[object Object],[object Object]\n"
    );

    // Number cast (GUARD aux 0) on wasm: identity, no guard import.
    let (bytes, printed) = d1_wasm(
        "function f(x) { const y = x as any as number; console.log(y + 1); }
f(41);
",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance
        .get_typed_func::<f64, f64>(&mut store, "f")
        .unwrap();
    f.call(&mut store, 41.0).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");

    // Compound field store on wasm (FieldSetKeep path).
    let (bytes, printed) =
        d1_wasm("function f() { const o = {x: 1}; o.x += 41; console.log(o.x); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");

    // Module globals on wasm (LOAD/STORE_GLOBAL typed accessors).
    let (bytes, printed) = d1_wasm(
        "let g = 41;\nfunction bump() { g = g + 1; }\nfunction f() { bump(); console.log(g); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let main = instance
        .get_typed_func::<(), f64>(&mut store, "main")
        .unwrap();
    main.call(&mut store, ()).unwrap();
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");

    // Void|Num global on wasm: hidden pair slots carry the undefined
    // arm across store/load, and Num|Str order does not matter.
    let (bytes, printed) = d1_wasm(
        "let g;\nconsole.log(g);\ng = 5;\nconsole.log(g);\nlet x = 1;\nx = \"a\";\nconsole.log(x);\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let main = instance
        .get_typed_func::<(), f64>(&mut store, "main")
        .unwrap();
    main.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "undefined\n5\na\n");

    // Nested JSON.stringify composition on wasm (escape + concat).
    let (bytes, printed) = d1_wasm(
        "function f() { const o = {i: {v: 1}, x: 2}; console.log(JSON.stringify(o)); }
",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(
        printed.lock().unwrap().as_str(),
        "{\"i\":{\"v\":1},\"x\":2}
"
    );

    // Checked array store on wasm (bounds split + STORE_ARR).
    let (bytes, printed) = d1_wasm(
        "function f() { const m = [[1, 2], [3, 4]]; m[1][0] = 9; console.log(m[1][0]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "9\n");

    // Object print on wasm (PRINT_OBJ host stub).
    let (bytes, printed) = d1_wasm("function f() { const o = {x: 1}; console.log(o); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "[object Object]\n");

    // Array-of-objects whole print on wasm (PRINT_ARR Obj leaf).
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [{x: 1}, {x: 2}]; console.log(a); }
",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(
        printed.lock().unwrap().as_str(),
        "[object Object],[object Object]
"
    );

    // Static-shape object field store/get on wasm (Batch EH).
    let (bytes, printed) =
        d1_wasm("function f() { const o = {x: 1}; o.x = 41; console.log(o.x + 1); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");

    // Whole-array printing on wasm (PRINT_ARR).
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20, 30]; console.log(a); const b = [true, false]; console.log(b); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "10,20,30\ntrue,false\n");

    // Loop-carried checked gets on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20, 30]; for (let i = 0; i < 5; i++) { console.log(a[i]); } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(
        printed.lock().unwrap().as_str(),
        "10\n20\n30\nundefined\nundefined\n"
    );

    // Checked-get condition (ArrIdx at JumpIfFalse) on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [0, 20]; if (a[0]) { console.log(\"a0t\"); } else { console.log(\"a0f\"); } if (a[9]) { console.log(\"a9t\"); } else { console.log(\"a9f\"); } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "a0f\na9f\n");

    // Checked-get while condition on wasm (splits in loop head).
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20, 0, 30]; let i = 0; while (a[i]) { console.log(a[i]); i = i + 1; } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "10\n20\n");

    // Stored IdxStr condition + StrCall on IdxStr receiver on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const s = \"route\"; let c = s[0]; if (c) { console.log(\"t\"); } let d = s[9]; if (d) { console.log(\"t9\"); } else { console.log(\"f9\"); } console.log(s[1].toUpperCase()); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "t\nf9\nO\n");

    // Chained && condition (PhiBool widening) on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [[10, 20]]; let i = 0; while (i < 1 && a[i][1]) { console.log(a[i][1]); i = i + 1; } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "20\n");

    // PhiBool through a local on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [[10, 20]]; let i = 0; let b = i < 1 && a[i][1]; if (b) { console.log(\"yes\"); } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "yes\n");

    // for-of over an array on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20, 30]; for (const v of a) { console.log(v); } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "10\n20\n30\n");

    // for-of over a string on wasm.
    let (bytes, printed) =
        d1_wasm("function f() { const s = \"route\"; for (const c of s) { console.log(c); } }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "r\no\nu\nt\ne\n");

    // for-in string keys on wasm.
    let (bytes, printed) =
        d1_wasm("function f() { const a = [10, 20]; for (const k in a) { console.log(k); } }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "0\n1\n");

    // String(n) + mixed concat on wasm.
    let (bytes, printed) =
        d1_wasm("function f() { console.log(String(42)); console.log(\"n=\" + 7); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\nn=7\n");

    // Template literal + String(bool) on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const n = 42; console.log(`v=${n}!`); console.log(String(true)); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "v=42!\ntrue\n");

    // Block-shadowed locals on wasm.
    let (bytes, printed) =
        d1_wasm("function f() { let x = 1; { let x = 2; console.log(x); } console.log(x); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "2\n1\n");

    // typeof checked-get on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10]; console.log(typeof a[0]); console.log(typeof a[9]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "number\nundefined\n");

    // typeof merged && (PhiBool) on wasm via flag provenance.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [1]; console.log(typeof (a[0] && true)); console.log(typeof (a[9] && true)); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "boolean\nundefined\n");

    // IdxStr phi merge + ArrIdx-right && in if on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const s = \"route\"; const c = true ? s[0] : s[9]; console.log(c); const a = [0, 20]; let i = 1; if (i < 2 && a[i]) { console.log(\"yes\"); } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "r\nyes\n");

    // || operator + IdxStr/Str widening on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20]; const y = a[9] || 43; console.log(y); const s = \"route\"; const c = true ? s[0] : \"zz\"; console.log(c.toUpperCase()); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "43\nR\n");

    // Break from inside a checked-get loop on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20, 30]; let i = 0; while (true) { let v = a[i]; if (!v) { break; } console.log(v); i = i + 1; } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "10\n20\n30\n");

    // IdxStr condition + && string result on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const s = \"route\"; if (s[0]) { console.log(\"t0\"); } if (s[9]) { console.log(\"t9\"); } else { console.log(\"f9\"); } const r = s && \"yo\"; console.log(r); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "t0\nf9\nyo\n");

    // Call bridge (ArrIdx -> elem-or-NaN argument) on wasm.
    let (bytes, printed) = d1_wasm(
        "function g(x) { return x + 1; }\nfunction f() { const a = [41]; console.log(g(a[0])); console.log(g(a[9])); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\nNaN\n");

    // ArrIdx relational comparisons on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [0, 20]; console.log(a[1] > 10); console.log(a[9] < 100); console.log(20 > a[1]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "true\nfalse\nfalse\n");

    // Nested array printing on wasm (depth-2 PRINT_ARR).
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [[10, 20], [30]]; console.log(a); console.log(a[1]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "10,20,30\n30\n");

    // Depth-3 nested arrays on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [[[1, 2], [3]], [[4]]]; console.log(a); console.log(a[1]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "1,2,3,4\n4\n");

    // Chained checked gets on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [[[1, 2], [3, 4]], [[5]]]; console.log(a[0][1][0]); console.log(a[9][0]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "3\nundefined\n");

    // && result value + ternary ArrIdx phi merge on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20]; let b = 1 < 2 && 1 >= 0; console.log(b); const x = true ? a[0] : a[9]; console.log(x); const y = false ? a[0] : a[9]; console.log(y); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "true\n10\nundefined\n");

    // Str truthiness in conditions on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { let s = \"route\"; if (s) { console.log(\"t1\"); } let e = \"\"; if (e) { console.log(\"t2\"); } else { console.log(\"f2\"); } while (s) { console.log(s); s = s.slice(1); } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(
        printed.lock().unwrap().as_str(),
        "t1\nf2\nroute\noute\nute\nte\ne\n"
    );

    // Ternary mixed phi + ArrIdx && in loop head on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20]; const x = true ? a[0] : 42; console.log(x); const y = false ? a[0] : 43; console.log(y); let i = 0; const b = [10, 20, 30]; while (b[i] && b[i + 1]) { console.log(b[i]); i = i + 1; } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "10\n43\n10\n20\n");

    // Chained get in a while condition on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [[10, 20], [0, 30]]; let i = 0; while (a[i][1]) { console.log(a[i][1]); i = i + 1; } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "20\n30\n");

    // Stored ArrIdx + NaN condition on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 20]; let x = a[9]; console.log(x); let n = 0 / 0; if (n) { console.log(\"then\"); } else { console.log(\"else\"); } }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "undefined\nelse\n");

    // Depth-4 nested arrays on wasm.
    let (bytes, printed) =
        d1_wasm("function f() { const a = [[[[10, 20]]], [[[30]]]]; console.log(a); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "10,20,30\n");

    // Nested checked-get condition + method-result elements on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [[1], []]; if (a[0]) { console.log(\"t0\"); } if (a[9]) { console.log(\"t9\"); } else { console.log(\"f9\"); } const s = \"route\"; const b = [s[0], s.toUpperCase()]; console.log(b); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "t0\nf9\nr,ROUTE\n");

    // Loop-head ternary IdxStr merge + stored || result on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const s = \"route\"; let i = 0; while (i < 3 ? s[i] : \"\") { console.log(s[i]); i = i + 1; } const a = [10]; let x = a[9] || 43; console.log(x); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "r\no\nu\n43\n");

    // ArrIdx arithmetic bridge on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [10, 0]; console.log(a[0] + 1); console.log(a[9] + 1); console.log(!a[9]); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "11\nNaN\ntrue\n");

    // ArrIdx Eq/Ne bridge on wasm.
    let (bytes, printed) = d1_wasm(
        "function f() { const a = [0, 20]; console.log(a[0] === undefined); console.log(a[9] === undefined); console.log(a[1] === 20); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "false\ntrue\ntrue\n");

    // Zero-capture closures and indirect CallValue dispatch on wasm.
    let (bytes, printed) =
        d1_wasm("function f() { const add = (a, b) => a + b; console.log(add(40, 2)); }\n");
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");

    let (bytes, printed) = d1_wasm(
        "function apply(g, x) { return g(x); }\nfunction f() { const inc = (x) => x + 1; console.log(apply(inc, 41)); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");

    let (bytes, printed) = d1_wasm(
        "function add(a, b) { return a + b; }\nfunction make() { return (x) => x * 2; }\nfunction f() { const g = add; console.log(g(20, 22)); const d = make(); console.log(d(21)); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n42\n");

    // By-value closure captures and indirect call dispatch on wasm.
    let (bytes, printed) = d1_wasm(
        "function make(n) { return () => n + 1; }\nfunction f() { const g = make(41); console.log(g()); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");

    let (bytes, printed) = d1_wasm(
        "function make(a, b) { return (x) => a * x + b; }\nfunction f() { const g = make(2, 3); console.log(g(4)); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "11\n");

    let (bytes, printed) = d1_wasm(
        "function apply(fn, x) { return fn(x); }\nfunction f() { const k = 10; console.log(apply((n) => n + k, 32)); }\n",
    );
    let (mut store, instance) = instantiate(&bytes, printed.clone());
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    f.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\n");
}

#[test]
fn d1_tier_matches_d0() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-tier-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.js");
    std::fs::write(
        &file,
        "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\nconsole.log(fib(20));\nconsole.log(\"hi\");\nconsole.log(true);\nlet n = 0;\nfunction f() { n = n + 1; return 1; }\nconsole.log(f() || 2);\nconsole.log(n);\nconst add = (a, b) => a + b;\nconsole.log(add(40, 2));\nfunction apply(fn, x) { return fn(x); }\nconst inc = (x) => x + 1;\nconsole.log(apply(inc, 41));\nfunction mk(k) { return (x) => x + k; }\nconst addk = mk(8);\nconsole.log(addk(34));\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let d1 = run_tier("d1");
    let d0 = run_tier("d0");
    assert_eq!(d1, "6765\nhi\ntrue\n1\n1\n42\n42\n42\n");
    assert_eq!(d1, d0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_closure_captures_tiers_match_node() {
    // D1 closures Phase 2: by-value immutable captures (factory over
    // params/constants, multiple captures, strings, objects, higher
    // order) must match D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-captures-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        "function make(n) { return () => n + 1; }\nconsole.log(make(41)());\n",
        "function make(a, b) { return (x) => a * x + b; }\nconst g = make(2, 3);\nconsole.log(g(4));\n",
        "function make(s) { return (x) => s + x; }\nconst g = make(\"a\");\nconsole.log(g(\"b\"));\n",
        "function make() { const o = {v: 41}; return () => o.v + 1; }\nconsole.log(make()());\n",
        "function apply(g, x) { return g(x); }\nconst k = 10;\nconsole.log(apply((n) => n + k, 32));\n",
        "const K = 40;\nfunction f() { const g = () => K + 2; console.log(g()); }\nf();\n",
        "function make(n) { return () => n * 2; }\nconst a = make(21);\nconst b = make(10);\nconsole.log(a());\nconsole.log(b());\nconsole.log(a());\n",
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("prog{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "case {i}: d1 vs node"
            );
        }
    }
    // D1 closures Phase 3: mutable/live-binding captures share heap
    // cells, including hoisted nested fn declarations that capture a
    // local before its initializer, mutual recursion via BindCapture,
    // per-iteration loop cells, and pair/union capture kinds.
    let live_sources = [
        "function make() { let n = 0; function inc() { n = n + 1; return n; } return inc; }\nconst c = make();\nconsole.log(c());\nconsole.log(c());\n",
        "function f() { let x = 1; const g = () => { x = x + 1; return x; }; console.log(g()); console.log(x); }\nf();\n",
        "function f() { let x = 1; const g = () => x; x = 2; console.log(g()); }\nf();\n",
        "function f() { function get() { return n; } let n = 1; console.log(get()); n = 2; console.log(get()); }\nf();\n",
        "function f() { function even(n) { return n === 0 ? 1 : odd(n - 1); } function odd(n) { return n === 0 ? 0 : even(n - 1); } console.log(even(6)); console.log(even(5)); }\nf();\n",
        "function f() { let t = 0; for (let i = 0; i < 4; i++) { t = t + (() => i)(); } console.log(t); }\nf();\n",
        "function f() { const s = \"ab\"; const x = s.codePointAt(0); const g = () => x; console.log(g()); }\nf();\n",
        "function f() { let x = 1; const g = () => { console.log(x); console.log(typeof x); }; g(); x = \"s\"; g(); }\nf();\n",
        "function make() { const k = 1; return () => k; }\nfunction f() { const a = make(); const b = make(); console.log(a === b); console.log(a === a); }\nf();\n",
        "function hi() { return 1; }\nconsole.log(hi);\nconsole.log(hi === hi);\n",
    ];
    for (i, src) in live_sources.iter().enumerate() {
        let file = dir.join(format!("live{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "live case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node live case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "live case {i}: d1 vs node"
            );
        }
    }
    // Function values remain an explicit Err when mixed at one indirect
    // call site (no unanimous parameter kind).
    let file = dir.join("mixedcn.js");
    std::fs::write(
        &file,
        "function apply(f, x) { return f(x); }\nfunction g() { console.log(apply((x) => x + 1, 1)); console.log(apply((x) => x * 2, 2)); }\ng();\n",
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "d1"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        !String::from_utf8_lossy(&out.stderr).is_empty(),
        "mixed callee kinds must Err"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_unions_leaf_and_closure_identity_match_node() {
    // Remaining D1 limits: NumStr union returns (closures and plain
    // functions), VoidNum stores into existing Num arrays, ArrIdx
    // captures with non-Num element kinds, mixed capture families, and
    // per-evaluation zero-capture closure identity.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-unions-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        "function f() { let x = 1; const g = () => x; console.log(g()); x = \"s\"; console.log(g()); console.log(typeof g()); }\nf();\n",
        "function pick(c) { if (c) return 1; return \"s\"; }\nconsole.log(pick(true)); console.log(pick(false)); console.log(typeof pick(false));\n",
        "function f() { const a = [1, 2]; a[0] = \"a\".codePointAt(9); console.log(a[0]); console.log(typeof a[0]); console.log(a[0] === undefined); console.log(a[1]); console.log(Object.is(a[0], NaN)); console.log(a.join(\",\")); }\nf();\n",
        "const t = [5];\nt[0] = \"a\".codePointAt(9);\nconsole.log(t[0]);\nconsole.log(t[0] === undefined);\n",
        "function f() { const a = [\"x\", \"y\"]; const v = a[0]; const g = () => { console.log(v); console.log(typeof v); }; g(); }\nf();\n",
        "function f() { const a = [{x: 41}]; const v = a[0]; const g = () => { console.log(v.x + 1); }; g(); }\nf();\n",
        "function f() { const a = [\"a\".codePointAt(9), 7]; const v = a[0]; const g = () => { console.log(v); console.log(typeof v); }; g(); }\nf();\n",
        "function f(c) { let x = c ? 1 : true; const g = () => { console.log(x); }; g(); }\nf(true); f(false);\n",
        "function f(c) { const s = \"ab\"; let x = c ? s[0] : s; const g = () => { console.log(x); console.log(typeof x); }; g(); }\nf(true); f(false);\n",
        "function mk() { return () => 1; }\nfunction mkDecl() { function inner() { return 2; } return inner; }\nfunction f() { const a = mk(); const b = mk(); console.log(a === b); console.log(a === a); const d1 = mkDecl(); const d2 = mkDecl(); console.log(d1 === d2); console.log(d1 === d1); const g = () => 1; const h = () => 1; console.log(g === g); console.log(g === h); }\nf();\n",
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("u{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "union case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node union case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "union case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_final_limits_match_node() {
    // D1 remaining limits cleanup: nested VoidNum widening, VoidNum array
    // search/JSON.stringify, NumStr call arguments/throws, and the
    // Node-compatible first line of Error `.stack` (no trace lines).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-final-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        "function f() { const a = [[1, 2]]; a[0][0] = \"a\".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(a[0][1]); }\nf();\n",
        "function f() { const a = [\"a\".codePointAt(9), 5, NaN]; console.log(a.indexOf(5)); console.log(a.indexOf(undefined)); console.log(a.includes(NaN)); console.log(JSON.stringify(a)); }\nf();\n",
        "function id(x) { console.log(x); console.log(typeof x); return x; }\nfunction f(c) { const q = c ? 42 : \"s\"; const r = id(q); console.log(r === q); try { throw q; } catch (e) { console.log(e); console.log(typeof e); } }\nf(true); f(false);\nfunction boom(c) { throw c ? 7 : \"z\"; }\nfunction k() { try { boom(true); } catch (e) { console.log(e); } try { boom(false); } catch (e) { console.log(e); } }\nk();\n",
        "function f() { try { throw new TypeError(\"boom\"); } catch (e) { console.log(e.stack.split(\"\\n\")[0]); } const er = new Error(); console.log(er.stack.split(\"\\n\")[0]); }\nf();\n",
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("final{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "final case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node final case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "final case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_remaining_structure_errors_match_node() {
    // D1 remaining structure-error cleanup: non-literal nested row
    // widening, two try/catch blocks around NumStr-returning callees,
    // NumStr object fields, and mixed cause sub-shapes.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-struct-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        // Non-literal row locals and shared rows widen to VoidNum.
        "function f() { const b = [1]; const a = [b]; a[0][0] = \"a\".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(b[0]); }\nfunction g() { const b = [1]; const c = [9]; const a = [b, c]; a[1][0] = \"a\".codePointAt(9); console.log(a[0][0]); console.log(b[0]); console.log(c[0]); console.log(a[1][0] === undefined); }\nf(); g();\n",
        // Two try/catch blocks with a NumStr-returning callee thrown.
        "function g(c) { return c ? 1 : \"s\"; }\nfunction f(c) {\n  try { throw g(c); } catch (e) { console.log(e); console.log(typeof e); }\n  try { throw g(!c); } catch (e) { console.log(e); console.log(typeof e); }\n}\nf(true); f(false);\n",
        // NumStr object fields, get/set, and cause option/cause stores.
        "function g(c) { const q = c ? 7 : \"x\"; const r = {x: q}; console.log(r.x); console.log(typeof r.x); r.x = c ? 0 : \"y\"; console.log(r.x); console.log(typeof r.x); const e = new Error(\"m\", {cause: q}); console.log(e.cause); console.log(typeof e.cause); return q; }\nfunction h() { const a = [\"u\", \"v\"]; const e = new Error(\"x\"); e.cause = a[0]; console.log(e.cause); console.log(typeof e.cause); const b = [10, 20]; const f = new Error(\"y\"); f.cause = b[1]; console.log(f.cause); console.log(typeof f.cause); }\nconsole.log(g(true)); console.log(g(false)); h();\n",
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("struct{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "struct case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node struct case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "struct case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_structure_limits_match_node() {
    // Residual D1 structure limits: module-global nested stores,
    // call-result/param rows, NumStr-bearing JSON.stringify, ObjNull
    // object fields/options unions, and further mixed capture families.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-residual-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"const h = [[5, 6]];
const k = [[[1, 8]]];
function f() { h[0][0] = "a".codePointAt(9); console.log(h[0][0]); console.log(h[0][0] === undefined); console.log(h[0][1]); }
function g() { k[0][0][0] = "a".codePointAt(9); console.log(k[0][0][0]); console.log(k[0][0][0] === undefined); console.log(k[0][0][1]); }
function mk() { return [1, 2]; }
function c1() { const a = [mk()]; a[0][0] = "a".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(a[0][1]); }
function mk2() { const r = [3, 4]; return r; }
function c2() { const a = [mk2()]; a[0][1] = "b".codePointAt(9); console.log(a[0][1]); console.log(a[0][1] === undefined); console.log(a[0][0]); }
function fill(a) { a[0][0] = "a".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(a[0][1]); }
function fill2(row) { const a = [row]; a[0][0] = "a".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(row[0]); }
f(); g(); c1(); c2(); fill([[5, 6]]); fill2([7]);
"#,
        r#"function f(c) { const q = c ? 7 : "x"; const r = {x: q, y: 2}; console.log(JSON.stringify(r)); const n = {a: {b: q}}; console.log(JSON.stringify(n)); }
f(true); f(false);
const arr = [{x: (true ? 1 : "s"), y: 2}];
console.log(JSON.stringify(arr));
"#,
        r#"function f(c) {
  const o = {a: 1, b: 2};
  const q = c ? o : null;
  const r = {x: q, y: 3};
  console.log(r.x === null);
  console.log(r.x === o);
  console.log(JSON.stringify(r));
  r.x = c ? null : o;
  console.log(r.x === null);
  const opts = c ? {cause: 7} : null;
  const e = new Error("m", opts);
  console.log(e.cause);
  if (c) { console.log(q.a); q.a = 2; console.log(q.a); }
  else { try { console.log(q.a); } catch (e) { console.log(e.name); } }
}
f(true); f(false);
"#,
        r#"function cb(c) { const b = c ? 1 : true; const g = () => { console.log(b); console.log(typeof b); }; g(); }
function rr(c) { const r = c ? /a/ : new RegExp("b", "g"); const g = () => { console.log(r.test("a")); console.log(r.test("b")); }; g(); }
cb(true); cb(false); rr(true); rr(false);
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("residual{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "residual case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node residual case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "residual case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_error_cause_globals_loops_caught_match_node() {
    // D1 Error `.cause` beyond straight-line locals: module globals
    // (including across a function boundary), loops, caught Errors, and
    // a Num|Str cause widened on one payload.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-cause-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        "let g;\nfunction set() { g = new Error(\"x\", { cause: 7 }); }\nfunction f() { set(); console.log(g.cause); }\nf();\n",
        "function f() { for (let i = 0; i < 3; i++) { const e = new Error(\"x\", { cause: i }); console.log(e.cause); } }\nf();\n",
        "function f() { try { throw new Error(\"c\", { cause: 9 }); } catch (e) { console.log(e.cause); } }\nf();\n",
        "function f() { const x = 0 ? 2 : \"s\"; const e = new Error(\"m\"); e.cause = x; console.log(e.cause); console.log(typeof e.cause); }\nf();\n",
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("cause{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "cause case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node cause case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "cause case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_globals_tiers_match_node() {
    // D1 module globals: uninitialized/undefined globals that later hold
    // numbers (Void|Num), Num<->Str stores in either order, and cross-fn
    // updates must match D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-globals-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        "let g;\nconsole.log(g);\ng = 5;\nconsole.log(g);\nconsole.log(typeof g);\ng = undefined;\nconsole.log(g === undefined);\n",
        "let h = undefined;\nh ??= 9;\nconsole.log(h);\nfunction bump() { h = 7; }\nbump();\nconsole.log(h);\n",
        "let n = 1;\nconsole.log(n);\nn = \"a\";\nconsole.log(n);\nconsole.log(typeof n);\nfunction setStr() { n = \"z\"; }\nsetStr();\nconsole.log(n);\n",
        "let s = \"x\";\ns = 2;\nconsole.log(s + 1);\nlet b = true;\nfunction flip() { b = false; }\nflip();\nconsole.log(b);\nlet acc = 0;\nfunction add(v) { acc = acc + v; }\nadd(2);\nadd(3);\nconsole.log(acc);\n",
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("prog{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "case {i}: d1 vs node"
            );
        }
    }
    // Null|Num globals now use the pair-backed NullNum union.
    let file = dir.join("nullnum.js");
    std::fs::write(
        &file,
        "let g = null;\ng = 5;\nconsole.log(g);\nconsole.log(typeof g);\n",
    )
    .unwrap();
    let d1 = run_tier(&file, "d1");
    let d0 = run_tier(&file, "d0");
    assert_eq!(d1, "5\nnumber\n");
    assert_eq!(d1, d0);
    // Str|Null globals now use the pair-backed StrNull union.
    let file = dir.join("nullstr.js");
    std::fs::write(&file, "let g = null;\ng = \"x\";\nconsole.log(g);\n").unwrap();
    let d1 = run_tier(&file, "d1");
    let d0 = run_tier(&file, "d0");
    assert_eq!(d1, "x\n");
    assert_eq!(d1, d0);
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node nullstr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(d1, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_d0_object_integrity_parity() {
    // Batch PAH48: Object integrity statics over the sealed static-shape
    // subset. T0 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-integrity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const o = {a: 1, b: 2};\n\
         Object.freeze(o);\n\
         o.a = 9;\n\
         console.log(o.a);\n\
         console.log(Object.isFrozen(o));\n\
         console.log(Object.isFrozen({}));\n\
         console.log(Object.isFrozen(Object.freeze({})));\n\
         const s = {a: 1};\n\
         Object.seal(s);\n\
         s.a = 5;\n\
         console.log(s.a);\n\
         console.log(Object.isSealed(s));\n\
         console.log(Object.isSealed({}));\n\
         const p = {a: 1};\n\
         Object.preventExtensions(p);\n\
         console.log(Object.isExtensible(p));\n\
         console.log(Object.isExtensible({}));\n\
         console.log(Object.isExtensible(1));\n\
         console.log(Object.isFrozen(1));\n\
         console.log(Object.isSealed(1));\n\
         const arr = [1, 2];\n\
         Object.freeze(arr);\n\
         arr[0] = 9;\n\
         console.log(arr.length);\n\
         console.log(arr[0]);\n\
         console.log(Object.isFrozen(arr));\n\
         const d = {a: 1, b: 2};\n\
         Object.defineProperties(d, {a: {value: 10, enumerable: false}, b: {value: 20, writable: false}});\n\
         console.log(Object.keys(d).join(','));\n\
         console.log(d.a);\n\
         console.log(d.b);\n\
         d.b = 99;\n\
         console.log(d.b);\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    let d0 = run_tier("d0");
    assert_eq!(t0, d0);
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_d0_for_of_iterator_parity() {
    // PAH52: T0 drives for-of through its native iterator ops while D0
    // runs the Symbol.iterator protocol desugar. Both must agree with
    // Node on arrays, strings (code points) and destructuring.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-forof-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "let sum = 0;\n\
         for (const x of [10, 20, 30]) { sum += x; }\n\
         console.log(sum);\n\
         let chars = 0;\n\
         let last = \"\";\n\
         for (const c of \"a\\u{1F642}b\") { chars++; last = c; }\n\
         console.log(chars);\n\
         console.log(last);\n\
         for (const [a, b] of [[1, 2], [3, 4]]) { console.log(a * b); }\n\
         let n = 0;\n\
         for (const x of [1, 2, 3, 4]) { if (x === 3) { break; } n += x; }\n\
         console.log(n);\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    let d0 = run_tier("d0");
    assert_eq!(t0, d0);
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_for_of_user_iterator_node_parity() {
    // PAH53: user-defined iterator objects in T0. `[Symbol.iterator]`
    // maps to the internal `__sym_iterator` field and `next`/`return` are
    // T0 function references. D0 is not in this comparison: its syntax
    // converter still rejects computed object-literal keys
    // (`[Symbol.iterator]`), so the same source cannot run there yet;
    // T0 must at least agree with Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-useriter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "function next(): { value: number; done: boolean } { console.log(\"next\"); return { value: 7, done: false }; }\n\
         function ret(): { value: number; done: boolean } { console.log(\"closed\"); return { value: 0, done: true }; }\n\
         function makeIter(): any { return { next: next, return: ret }; }\n\
         const iterable = { [Symbol.iterator]: makeIter };\n\
         for (const v of iterable) { console.log(v); break; }\n\
         function nextDone(): { value: number; done: boolean } { console.log(\"nextDone\"); return { value: 9, done: true }; }\n\
         function ret2(): { value: number; done: boolean } { console.log(\"closed2\"); return { value: 0, done: true }; }\n\
         function makeIter2(): any { return { next: nextDone, return: ret2 }; }\n\
         const iterable2 = { [Symbol.iterator]: makeIter2 };\n\
         for (const v of iterable2) { console.log(\"body\"); }\n\
         console.log(\"after\");\n",
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "t0"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "t0: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let t0 = String::from_utf8_lossy(&out.stdout).into_owned();
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_d0_for_of_method_iterator_parity() {
    // PAH54: method-shorthand iterators with `this`-carried state, close on
    // break and close on a body `return`. T0 hoists the methods to top-level
    // functions (sealed tier has no function-value expression) and passes the
    // iterator as `this`; D0 runs the ordinary protocol desugar. Both must
    // agree with Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-method-iter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const iterable = {\n\
           [Symbol.iterator]() {\n\
             return {\n\
               i: 0,\n\
               next() { this.i = this.i + 1; return { value: this.i, done: this.i > 3 }; },\n\
               return() { console.log(\"close\"); console.log(this.i); return { value: 0, done: true }; }\n\
             };\n\
           }\n\
         };\n\
         for (const v of iterable) { console.log(v); if (v === 2) { break; } }\n\
         function run(): void {\n\
           const it2 = { [Symbol.iterator]() { return { k: 0, next() { this.k = this.k + 1; return { value: this.k, done: false }; }, return() { console.log(\"ret\"); return { done: true }; } }; } };\n\
           for (const v of it2) { if (v === 1) { return; } }\n\
         }\n\
         run();\n\
         console.log(\"after\");\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    let d0 = run_tier("d0");
    assert_eq!(t0, d0);
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_d0_try_catch_finally_parity() {
    // T0 exception regions (throw/catch/finally, completion override,
    // break/continue through finally, iterator close on throw) against
    // D0's completion VM and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-try-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "let out = \"\";\n\
         try { throw new Error(\"x\"); } catch (e) { console.log(e.message); } finally { out = out + \"f\"; }\n\
         console.log(out);\n\
         function f(): number { try { return 1; } finally { return 2; } }\n\
         console.log(f());\n\
         function g(): number { let x = 0; try { x = 5; throw 1; } catch (e) { console.log(x); } finally { console.log(\"fin\"); } return x; }\n\
         console.log(g());\n\
         function boom(): void { throw new Error(\"y\"); }\n\
         try { boom(); } catch (e) { console.log(e.message); }\n\
         function h(): string { let log = \"\"; for (let i = 0; i < 3; i++) { try { if (i === 1) { continue; } if (i === 2) { break; } log = log + \"b\"; } finally { log = log + \"f\"; } } return log; }\n\
         console.log(h());\n\
         const it = {\n\
           i: 0,\n\
           log: \"\",\n\
           next() { this.i = this.i + 1; return { value: this.i, done: this.i > 3 }; },\n\
           return() { this.log = this.log + \"close\"; return { done: true }; },\n\
           [Symbol.iterator]() { return this; }\n\
         };\n\
         try { for (const v of it) { throw 1; } } catch (e) { console.log(\"caught\"); }\n\
         console.log(it.log);\n\
         const er = new Error(\"proto\");\n\
         console.log(er.message);\n\
         console.log(er.name);\n\
         console.log(er instanceof Error);\n\
         console.log(typeof er.stack);\n\
         console.log(er.stack.split(\"\\n\")[0]);\n\
         console.log(er.cause);\n\
         const causer = new Error(\"outer\", { cause: new Error(\"inner\") });\n\
         console.log(causer.cause instanceof Error);\n\
         console.log(causer.cause.message);\n\
         console.log(new TypeError(\"t\") instanceof Error);\n\
         try { throw new Error(\"ct\"); } catch (ce) { console.log(ce.message); console.log(ce instanceof Error); }\n\
         try { throw 1; } catch (pe) { console.log(pe instanceof Error); }\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    let d0 = run_tier("d0");
    assert_eq!(t0, d0);
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_clif_astral_string_parity() {
    // Astral string operations: T0, D0, Clif and Node must agree on
    // UTF-16 code-unit indexing/search wherever the result is a
    // representable value (a lone surrogate half is not: the UTF-8-backed
    // value yields "" for a trailing half and the whole scalar for a
    // leading half, recorded in the interp's utf16_astral_string_ops).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-astral-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const s = \"a\\u{1F600}b\";\n\
         console.log(s.length);\n\
         console.log(s.indexOf(\"b\"));\n\
         console.log(s.indexOf(\"\\u{1F600}\"));\n\
         console.log(s.lastIndexOf(\"a\"));\n\
         console.log(s.includes(\"b\"));\n\
         console.log(s.startsWith(\"\\u{1F600}\", 1));\n\
         console.log(s.endsWith(\"b\"));\n\
         console.log(s.charCodeAt(0));\n\
         console.log(s.charCodeAt(1));\n\
         console.log(s.charCodeAt(2));\n\
         console.log(s.codePointAt(0));\n\
         console.log(s.codePointAt(1));\n\
         console.log(s.codePointAt(2));\n\
         console.log(s.slice(1, 3));\n\
         console.log(s.substring(0, 3));\n\
         console.log(s.substr(1, 2));\n\
         console.log(s.padEnd(6, \"\\u{1F600}\").length);\n\
         console.log(s.slice(1, 3).length);\n\
         console.log(s.substring(0, 3).length);\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_clif_code_point_at_oob_parity() {
    // PAH54: codePointAt OOB must be observable as undefined on every
    // tier (print, typeof, ===/!==, Object.is) while in-range code
    // points stay numbers and charCodeAt OOB stays NaN. Node-verified
    // when node is available.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-cp-oob-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const s = \"a\";\n\
         console.log(s.codePointAt(9));\n\
         console.log(s.codePointAt(0));\n\
         console.log(typeof s.codePointAt(9));\n\
         console.log(typeof s.codePointAt(0));\n\
         console.log(s.codePointAt(9) === undefined);\n\
         console.log(s.codePointAt(0) === 97);\n\
         console.log(s.codePointAt(9) === null);\n\
         console.log(s.codePointAt(9) !== undefined);\n\
         console.log(Object.is(s.codePointAt(9), undefined));\n\
         console.log(Object.is(s.codePointAt(0), 97));\n\
         console.log(s.charCodeAt(9));\n\
         console.log(s.charCodeAt(0));\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_clif_code_point_at_oob_through_locals_returns() {
    // PAH55: the codePointAt OOB tag survives locals, if/while phi joins,
    // returns and String()/template display. In-range code points stay
    // byte-identical numbers and relational compare is untouched.
    // Node-verified when node is available; single-arg prints only (T0
    // does not insert separators between multiple print args).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-cp-locals-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const x = \"a\".codePointAt(9);\n\
         console.log(x);\n\
         console.log(typeof x);\n\
         console.log(x === undefined);\n\
         console.log(x !== undefined);\n\
         console.log(Object.is(x, undefined));\n\
         const y = \"a\".codePointAt(0);\n\
         console.log(y);\n\
         console.log(typeof y);\n\
         console.log(y === undefined);\n\
         console.log(y < 98);\n\
         console.log(y + 1);\n\
         function f(): number { return \"a\".codePointAt(9); }\n\
         function g(): number { return \"a\".codePointAt(0); }\n\
         console.log(f());\n\
         console.log(typeof f());\n\
         console.log(f() === undefined);\n\
         console.log(g());\n\
         console.log(typeof g());\n\
         console.log(String(\"a\".codePointAt(9)));\n\
         console.log(String(\"a\".codePointAt(0)));\n\
         console.log(`${ \"a\".codePointAt(9) }`);\n\
         let z = \"a\".codePointAt(9);\n\
         if (x === undefined) { z = \"a\".codePointAt(0); }\n\
         console.log(z);\n\
         let w = \"a\".codePointAt(0);\n\
         if (x === undefined) { w = \"a\".codePointAt(9); }\n\
         console.log(w);\n\
         console.log(typeof w);\n\
         let k = \"a\".codePointAt(9);\n\
         while (k === undefined && y > 0) { k = \"a\".codePointAt(0); }\n\
         console.log(k);\n\
         console.log(typeof k);\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_clif_nan_join_marker_parity() {
    // PAH56: the codePointAt OOB marker is a reserved quiet-NaN payload, so
    // a join that mixes it with a genuine NaN must still report the NaN as a
    // number (not undefined), and a genuine NaN must never be mistaken for
    // the marker. Node-verified when node is available.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-nan-join-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const x = 0/0;\n\
         const y = \"a\".codePointAt(9);\n\
         let j = x;\n\
         if (y === 0) { j = y; }\n\
         console.log(j);\n\
         console.log(typeof j);\n\
         let k = x;\n\
         if (y !== 0) { k = y; }\n\
         console.log(k);\n\
         console.log(typeof k);\n\
         console.log(x === x);\n\
         console.log(y === y);\n\
         const z = Math.sqrt(-1);\n\
         console.log(z);\n\
         console.log(z === z);\n\
         console.log(typeof z);\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_clif_code_point_at_oob_through_fields_elements() {
    // PAH56: the codePointAt OOB tag survives object fields and array
    // elements through the reserved quiet-NaN marker; a real NaN stored
    // in the same slot is not mistaken for undefined. Node-verified.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-cp-slots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "const o = { x: \"a\".codePointAt(9), y: \"a\".codePointAt(0) };\n\
         console.log(o.x);\n\
         console.log(typeof o.x);\n\
         console.log(o.x === undefined);\n\
         console.log(o.x !== undefined);\n\
         console.log(Object.is(o.x, undefined));\n\
         console.log(String(o.x));\n\
         console.log(`${o.x}`);\n\
         console.log(o.y);\n\
         console.log(typeof o.y);\n\
         console.log(o.y === undefined);\n\
         console.log(o.y < 98);\n\
         const a = [\"a\".codePointAt(9), \"a\".codePointAt(0)];\n\
         console.log(a[0]);\n\
         console.log(typeof a[0]);\n\
         console.log(a[0] === undefined);\n\
         console.log(Object.is(a[0], undefined));\n\
         console.log(String(a[0]));\n\
         console.log(a[1]);\n\
         console.log(typeof a[1]);\n\
         console.log(a[1] === undefined);\n\
         const b = [1];\n\
         b[0] = \"a\".codePointAt(9);\n\
         console.log(b[0]);\n\
         console.log(typeof b[0]);\n\
         console.log(b[0] === undefined);\n\
         b[0] = NaN;\n\
         console.log(b[0]);\n\
         console.log(typeof b[0]);\n\
         console.log(b[0] === undefined);\n\
         console.log(Object.is(b[0], undefined));\n\
         console.log(b[0] !== b[0]);\n\
         const c = { z: 1 };\n\
         c.z = \"a\".codePointAt(9);\n\
         console.log(c.z);\n\
         console.log(typeof c.z);\n\
         console.log(c.z === undefined);\n\
         c.z = NaN;\n\
         console.log(c.z);\n\
         console.log(typeof c.z);\n\
         console.log(c.z === undefined);\n\
         console.log(Object.is(c.z, undefined));\n\
         const n = [[\"a\".codePointAt(9)]];\n\
         console.log(n[0][0]);\n\
         console.log(typeof n[0][0]);\n\
         console.log(n[0][0] === undefined);\n",
    )
    .unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t0_clif_code_point_at_oob_args_any_union_slots() {
    // PAH61: the codePointAt OOB tag crosses direct Num call arguments
    // (with callee typeof/===/Object.is/String/truthiness/arithmetic and
    // pass-through returns) and bare F64 Any/Union slots (locals, object
    // fields, array elements), matching D0 and Node on every tier.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-cp-args-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    let src = r#"function show(x: number): void {
  console.log(x);
  console.log(typeof x);
  console.log(x === undefined);
  console.log(x !== undefined);
  console.log(Object.is(x, undefined));
  console.log(String(x));
  console.log(`${x}`);
  console.log(!x);
  if (x) { console.log("t"); } else { console.log("f"); }
  console.log(x + 1);
}
show("a".codePointAt(9));
show("a".codePointAt(0));
function echo(x: number): number { return x; }
console.log(echo("a".codePointAt(9)));
console.log(typeof echo("a".codePointAt(9)));
console.log(echo("a".codePointAt(0)));
console.log(echo("a".codePointAt(0)) === 97);
function twice(x: number): number { return x; }
console.log(twice(twice("a".codePointAt(9))));
function viaLocal(): number { const v = "a".codePointAt(9); return echo(v); }
console.log(viaLocal());
function viaParam(x: number): number { return echo(x); }
console.log(viaParam("a".codePointAt(9)));
function viaField(): number { const o = { x: "a".codePointAt(9) }; return echo(o.x); }
console.log(viaField());
console.log(Math.max("a".codePointAt(9), 1));
console.log(Math.max("a".codePointAt(0), 1));
let a1: any = "a".codePointAt(9);
console.log(a1);
console.log(a1 === undefined);
console.log(Object.is(a1, undefined));
let a2: any = "a".codePointAt(0);
console.log(a2);
console.log(a2 === undefined);
const oa: { x: any } = { x: "a".codePointAt(9) };
console.log(oa.x);
console.log(oa.x === undefined);
console.log(oa.x !== undefined);
console.log(Object.is(oa.x, undefined));
const aa: any[] = ["a".codePointAt(9), "a".codePointAt(0)];
console.log(aa[0]);
console.log(aa[0] === undefined);
console.log(aa[1]);
let u1: number | undefined = "a".codePointAt(9);
console.log(u1);
console.log(u1 === undefined);
console.log(typeof u1);
console.log(String(u1));
console.log(u1 + 1);
console.log(!u1);
if (u1) { console.log("t"); } else { console.log("f"); }
let u2: number | undefined = "a".codePointAt(0);
console.log(u2);
console.log(u2 === undefined);
console.log(typeof u2);
console.log(String(u2));
console.log(u2 + 1);
console.log(!u2);
if (u2) { console.log("t"); } else { console.log("f"); }
const ua: (number | undefined)[] = ["a".codePointAt(9), "a".codePointAt(0)];
console.log(ua[0]);
console.log(ua[0] === undefined);
console.log(ua[1]);
const uo: { x: number | undefined } = { x: "a".codePointAt(9) };
console.log(uo.x);
console.log(uo.x === undefined);
console.log(typeof uo.x);
"#;
    std::fs::write(&file, src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "wasm-e2e")]
#[test]
fn wasm_build_concat_executes_under_wasmtime() {
    use std::sync::{Arc, Mutex};
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-wasm-concat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "export function calc(): number { const s: string = \"ab\" + \"cd\"; if (s === \"abcd\") { return 42; } return 0; }\nconsole.log(calc());\nconsole.log(\"ab\" + \"cd\");\n",
    )
    .unwrap();
    let outdir = dir.join("out");
    let out = Command::new(bin)
        .args([
            "build",
            file.to_str().unwrap(),
            "--out",
            outdir.to_str().unwrap(),
            "--wasm",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "build --wasm: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(outdir.join("prog.wasm")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    fn read_str(caller: &mut wasmtime::Caller<'_, WasmHarness>, ptr: i32) -> String {
        let mem = caller
            .get_export("memory")
            .and_then(|e| e.into_memory())
            .expect("exported memory");
        let data = mem.data(&*caller);
        let len =
            i64::from_le_bytes(data[ptr as usize..ptr as usize + 8].try_into().unwrap()) as usize;
        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len]).into_owned()
    }
    fn write_str(caller: &mut wasmtime::Caller<'_, WasmHarness>, text: &str) -> i32 {
        let ptr = caller.data().bump;
        caller.data_mut().bump += 8 + text.len() as u32;
        let mem = caller
            .get_export("memory")
            .and_then(|e| e.into_memory())
            .expect("exported memory");
        let mut buf = (text.len() as i64).to_le_bytes().to_vec();
        buf.extend_from_slice(text.as_bytes());
        mem.write(&mut *caller, ptr as usize, &buf).unwrap();
        ptr as i32
    }

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes).unwrap();
    let mut linker = wasmtime::Linker::new(&engine);
    for import in module.imports() {
        let name = import.name().to_string();
        match name.as_str() {
            "anagama_print_num" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>, x: f64| {
                            let s = anagama_lir::fmt_num(x);
                            caller.data_mut().out.lock().unwrap().push_str(&s);
                        },
                    )
                    .unwrap();
            }
            "anagama_print_str" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32| {
                            let s = read_str(&mut caller, ptr);
                            caller.data_mut().out.lock().unwrap().push_str(&s);
                        },
                    )
                    .unwrap();
            }
            "anagama_str_concat" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>, a: i32, b: i32| -> i32 {
                            let text =
                                format!("{}{}", read_str(&mut caller, a), read_str(&mut caller, b));
                            write_str(&mut caller, &text)
                        },
                    )
                    .unwrap();
            }
            "anagama_str_eq" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>, a: i32, b: i32| -> i32 {
                            (read_str(&mut caller, a) == read_str(&mut caller, b)) as i32
                        },
                    )
                    .unwrap();
            }
            other => panic!("unexpected import {other}"),
        }
    }
    let printed = Arc::new(Mutex::new(String::new()));
    let mut store = wasmtime::Store::new(
        &engine,
        WasmHarness {
            bump: 8192,
            out: printed.clone(),
        },
    );
    let instance = linker.instantiate(&mut store, &module).unwrap();
    let calc = instance
        .get_typed_func::<(), f64>(&mut store, "calc")
        .unwrap();
    assert_eq!(calc.call(&mut store, ()).unwrap(), 42.0);
    let main = instance
        .get_typed_func::<(), ()>(&mut store, "main")
        .unwrap();
    main.call(&mut store, ()).unwrap();
    assert_eq!(printed.lock().unwrap().as_str(), "42\nabcd\n");
}

#[test]
fn patch_tier_json_executes() {
    // Sealed JSON program through the CLI patch (stencil) tier:
    // JSON_PARSE + JSON_DECODE_INTO host calls via registered hosts.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-patch-json-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "export type Rec = {a: number, b: number, name: string};\nexport function summ(s: string, o: Rec): number { decodeInto(s, o); return o.a + o.b; }\nexport function f(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\"}\") as Rec; return o.a + o.b; }\nexport function g(): number { const o: Rec = {a: 0, b: 0, name: \"\"}; return summ(\"{\\\"a\\\":10,\\\"b\\\":20,\\\"name\\\":\\\"yo\\\"}\", o); }\nexport function h(): number { const o: Rec = {a: 0, b: 7, name: \"\"}; return summ(\"{\\\"a\\\":5}\", o); }\nconsole.log(f());\nconsole.log(g());\nconsole.log(h());\n",
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "patch"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run --tier patch: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "3\n30\n12\n");
    // Same program through patch tier with --opt (aegraph pass +
    // NOP elimination feeding the stencil backend).
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "patch", "--opt"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run --tier patch --opt: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "3\n30\n12\n");
}

#[test]
fn patch_tier_guard_executes() {
    // Sealed `as` casts through the CLI patch tier: aux-3 object
    // and aux-1 string GUARDs via anagama_guard_check host.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-patch-guard-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "export type P = {x: number};\nconst o: P = {x: 7};\nconst p = o as P;\nconsole.log(p.x);\nconst s: string = \"hello\";\nconst t = s as string;\nconsole.log(t === \"hello\");\n",
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "patch"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run --tier patch (guard): {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "7\ntrue\n");
}

#[test]
fn sealed_read_text_file_positive() {
    // Positive sealed readTextFile through the CLI clif tier
    // with the real host (contents round-trip).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-read-positive-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = dir.join("msg.txt");
    std::fs::write(&data, "sealed-file-contents").unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        format!(
            "export function f(): string {{ return readTextFile(\"{}\"); }}\nconsole.log(f());\n",
            data.display()
        ),
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "clif"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "sealed readTextFile run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "sealed-file-contents\n"
    );
}

#[test]
fn d0_deep_recursion_matches_node() {
    // CLI d0 tier (big-stack) vs Node at recursion depth 5000:
    // identical stdout (Batch DX conformance pin).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-deep-rec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "function f(n) { return n <= 0 ? 0 : f(n - 1) + 1; }\nconsole.log(f(5000));\n",
    )
    .unwrap();
    let ours = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "d0"])
        .output()
        .unwrap();
    assert!(
        ours.status.success(),
        "d0 deep recursion: {}",
        String::from_utf8_lossy(&ours.stderr)
    );
    let node = Command::new("sh")
        .args(["-c", "command -v node"])
        .output()
        .unwrap();
    let node_bin = String::from_utf8_lossy(&node.stdout).trim().to_string();
    if !node_bin.is_empty() {
        let theirs = Command::new(&node_bin)
            .arg(file.to_str().unwrap())
            .output()
            .unwrap();
        assert!(theirs.status.success(), "node deep recursion failed");
        assert_eq!(ours.stdout, theirs.stdout);
    }
    assert_eq!(String::from_utf8_lossy(&ours.stdout), "5000\n");
}

#[test]
fn deep_nesting_cli_clean_err() {
    // 50000-deep parens: pre-fix the CLI aborted (exit 134,
    // oxc parser stack overflow on the main thread). The CLI
    // now runs on a big-stack thread and the converter depth
    // guard Errs cleanly (exit 1, never abort).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-deepnest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    let n = 50000;
    std::fs::write(
        &file,
        format!("console.log({}42{});\n", "(".repeat(n), ")".repeat(n)),
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "d0"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "must Err cleanly, not abort");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("nested too deeply"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn patch_tier_guard_failure_exits_3() {
    // Sealed cast of null through the CLI patch tier: the aux-3
    // GUARD host exits the process with code 3 (fatal-exit guard
    // contract). Pinned via subprocess (in-process exit would
    // kill the test runner).
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-patch-guardfail-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "export type P = {x: number};\nconst o: P | null = null;\nconst p = o as P;\nconsole.log(p.x);\n",
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "patch"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("guard failed"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(feature = "wasm-e2e")]
#[test]
fn wasm_json_decode_into_executes() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-wasm-json-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    std::fs::write(
        &file,
        "export type Rec = {a: number, b: number, name: string};\nexport function summ(s: string, o: Rec): number { decodeInto(s, o); return o.a + o.b; }\nexport function f(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\"}\") as Rec; return o.a + o.b; }\nexport function g(): number { const o: Rec = {a: 0, b: 0, name: \"\"}; return summ(\"{\\\"a\\\":10,\\\"b\\\":20,\\\"name\\\":\\\"yo\\\"}\", o); }\nexport function h(): number { const o: Rec = {a: 0, b: 7, name: \"\"}; return summ(\"{\\\"a\\\":5}\", o); }\nconsole.log(f());\nconsole.log(g());\nconsole.log(h());\n",
    )
    .unwrap();
    let outdir = dir.join("out");
    let out = Command::new(bin)
        .args([
            "build",
            file.to_str().unwrap(),
            "--out",
            outdir.to_str().unwrap(),
            "--wasm",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "build --wasm: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(outdir.join("prog.wasm")).unwrap();
    // (temp dir removed at end of test, after the clif-tier subprocess run)

    fn read_str(data: &[u8], ptr: usize) -> String {
        let len = i64::from_le_bytes(data[ptr..ptr + 8].try_into().unwrap()) as usize;
        String::from_utf8_lossy(&data[ptr + 8..ptr + 8 + len]).into_owned()
    }
    fn read_i64(data: &[u8], off: usize) -> i64 {
        i64::from_le_bytes(data[off..off + 8].try_into().unwrap())
    }
    fn decode_into(
        caller: &mut wasmtime::Caller<'_, WasmHarness>,
        src_ptr: i32,
        names: i32,
        types: i32,
        n: i32,
        obj: i32,
    ) -> i32 {
        let mem = caller
            .get_export("memory")
            .and_then(|e| e.into_memory())
            .expect("exported memory");
        let data = mem.data(&*caller).to_vec();
        let text = read_str(&data, src_ptr as usize);
        let obj_json = match anagama_lir::json::parse_json(&text).unwrap() {
            anagama_lir::json::Json::Obj(m) => m,
            _ => panic!("JSON root not object"),
        };
        let mut writes: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut bump = caller.data().bump;
        for i in 0..n as usize {
            let name = read_str(&data, read_i64(&data, names as usize + i * 8) as usize);
            let ty = read_i64(&data, types as usize + i * 8);
            let slot = (obj as usize) + i * 8;
            match (ty, obj_json.get(&name)) {
                (0, Some(anagama_lir::json::Json::Num(x))) => {
                    writes.push((slot, x.to_bits().to_le_bytes().to_vec()))
                }
                (1, Some(anagama_lir::json::Json::Str(s))) => {
                    let mut buf = (s.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(s.as_bytes());
                    let p = bump;
                    bump += (buf.len() as u32).div_ceil(8) * 8;
                    writes.push((p as usize, buf));
                    writes.push((slot, (p as i64).to_le_bytes().to_vec()));
                }
                (2, Some(anagama_lir::json::Json::Bool(b))) => {
                    writes.push((slot, (*b as i64).to_le_bytes().to_vec()))
                }
                (_, None) => {} // Clif semantics: slot untouched
                _ => panic!("JSON field {name} type mismatch"),
            }
        }
        caller.data_mut().bump = bump;
        for (addr, bytes) in writes {
            mem.write(&mut *caller, addr, &bytes).unwrap();
        }
        obj
    }

    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, &bytes).unwrap();
    let mut linker = wasmtime::Linker::new(&engine);
    for import in module.imports() {
        let name = import.name().to_string();
        match name.as_str() {
            "anagama_alloc_obj" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>, n: i32| -> i32 {
                            let ptr = caller.data().bump;
                            caller.data_mut().bump += (n as u32) * 8;
                            ptr as i32
                        },
                    )
                    .unwrap();
            }
            "anagama_alloc_arr" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>, n: i32| -> i32 {
                            let ptr = caller.data().bump;
                            caller.data_mut().bump += (n as u32) * 8 + 8;
                            let mem = caller
                                .get_export("memory")
                                .and_then(|e| e.into_memory())
                                .expect("exported memory");
                            mem.write(&mut caller, ptr as usize, &(n as i64).to_le_bytes())
                                .unwrap();
                            ptr as i32
                        },
                    )
                    .unwrap();
            }
            "anagama_json_parse" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>,
                         src: i32,
                         names: i32,
                         types: i32,
                         n: i32|
                         -> i32 {
                            let obj = caller.data().bump as i32;
                            caller.data_mut().bump += (n as u32) * 8;
                            decode_into(&mut caller, src, names, types, n, obj)
                        },
                    )
                    .unwrap();
            }
            "anagama_print_num" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |caller: wasmtime::Caller<'_, WasmHarness>, x: f64| {
                            let s = anagama_lir::fmt_num(x);
                            caller.data().out.lock().unwrap().push_str(&s);
                        },
                    )
                    .unwrap();
            }
            "anagama_print_str" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>, ptr: i32| {
                            let s = {
                                let mem = caller
                                    .get_export("memory")
                                    .and_then(|e| e.into_memory())
                                    .expect("exported memory");
                                let data = mem.data(&caller);
                                read_str(data, ptr as usize)
                            };
                            caller.data().out.lock().unwrap().push_str(&s);
                        },
                    )
                    .unwrap();
            }
            "anagama_json_decode_into" => {
                linker
                    .func_wrap(
                        "anagama",
                        name.as_str(),
                        |mut caller: wasmtime::Caller<'_, WasmHarness>,
                         src: i32,
                         names: i32,
                         types: i32,
                         n: i32,
                         obj: i32|
                         -> i32 {
                            decode_into(&mut caller, src, names, types, n, obj)
                        },
                    )
                    .unwrap();
            }
            other => panic!("unexpected import {other}"),
        }
    }
    let mut store = wasmtime::Store::new(
        &engine,
        WasmHarness {
            bump: 8192,
            out: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
        },
    );
    let instance = linker.instantiate(&mut store, &module).unwrap();
    let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
    assert_eq!(f.call(&mut store, ()).unwrap(), 3.0);
    let g = instance.get_typed_func::<(), f64>(&mut store, "g").unwrap();
    assert_eq!(g.call(&mut store, ()).unwrap(), 30.0);
    let orig_dir = std::env::temp_dir().join(format!("anagama-wasm-json-{}", std::process::id()));
    let h = instance.get_typed_func::<(), f64>(&mut store, "h").unwrap();
    assert_eq!(h.call(&mut store, ()).unwrap(), 12.0);

    // Same program through the clif tier subprocess: identical results
    // incl. missing-field slot preservation (b stays 7).
    let run = Command::new(bin)
        .args([
            "run",
            orig_dir.join("prog.ts").to_str().unwrap(),
            "--tier",
            "clif",
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "clif tier: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout), "3\n30\n12\n");
    let _ = std::fs::remove_dir_all(&orig_dir);
}

#[test]
fn scalar_union_eq_rel_void_parity() {
    // number|undefined and string|undefined compared against non-undefined
    // operands (and typeof) on every tier, including the codePointAt OOB
    // marker and explicit undefined. Node-verified when available.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-union-void-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    let src = r#"let u: number | undefined = 97;
console.log(u === 97);
console.log(u !== 97);
console.log(u === 98);
console.log(u < 98);
console.log(u >= 97);
let d: number | undefined = undefined;
console.log(d === undefined);
console.log(d === 97);
console.log(d < 98);
console.log(typeof d);
let oob: number | undefined = "a".codePointAt(9);
console.log(oob === undefined);
console.log(oob === 97);
console.log(oob < 98);
console.log(oob > 1);
console.log(typeof oob);
let cp: number | undefined = "a".codePointAt(0);
console.log(cp === 97);
console.log(cp !== 97);
console.log(cp < 98);
console.log(typeof cp);
let s: string | undefined = "x";
console.log(s === "x");
console.log(s !== "x");
console.log(s === "y");
console.log(s === 97);
console.log(typeof s);
let t: string | undefined = undefined;
console.log(t === undefined);
console.log(t === "x");
console.log(s === t);
console.log(typeof t);
"#;
    std::fs::write(&file, src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn any_typeof_and_dynamic_method_tiers() {
    // typeof on a genuinely dynamic `any` value is classified by T0, D0
    // and (PAH62) the sealed LIR/clif tiers via the runtime tag. A dynamic
    // `any` receiver holding a callable field is callable in T0/D0.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-any-dyn-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    let src = r#"function what(x: any): string { return typeof x; }
console.log(what(1));
console.log(what("a"));
console.log(what(true));
console.log(what(null));
console.log(what(undefined));
let a: any = "a".codePointAt(9);
console.log(typeof a);
console.log(a === 97);
let b: any = "a".codePointAt(0);
console.log(typeof b);
console.log(b === 97);
const o: any = { base: 10, add(x: number): number { return this.base + x; } };
console.log(o.add(5));
const box: any = { f: (x: number): number => x * 2 };
console.log(box.f(21));
"#;
    std::fs::write(&file, src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let typeof_file = dir.join("typeof.ts");
    std::fs::write(
        &typeof_file,
        "export function f(x: any): string { return typeof x; }\nconsole.log(f(1));\n",
    )
    .unwrap();
    let run = |path: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", path.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0_typeof = run(&typeof_file, "t0");
    assert_eq!(t0_typeof, run(&typeof_file, "lir"));
    assert_eq!(t0_typeof, run(&typeof_file, "clif"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn any_return_null_string_bool_number_tiers() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-any-ret-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    let src = r#"function sideNull(): any { return null; }
function sideStr(): any { return "hi"; }
function sideBool(): any { return true; }
function sideNum(): any { return 42; }
function pass(x: any): any { return x; }
console.log(sideNull(), sideStr(), sideBool(), sideNum());
console.log(typeof sideNull(), typeof sideStr(), typeof sideBool(), typeof sideNum());
console.log(pass(null), pass("s"), pass(false), pass(7));
console.log(sideNull() === null, sideStr() === "hi", sideBool() === true, sideNum() === 42);
"#;
    std::fs::write(&file, src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(
        t0,
        "null hi true 42\nobject string boolean number\nnull s false 7\ntrue true true true\n"
    );
    assert_eq!(t0, run_tier("lir"));
    assert_eq!(t0, run_tier("clif"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sealed_dynamic_any_and_union_parity() {
    // PAH62: dynamic `typeof` on any, NaN-boxed mixed scalar unions
    // (number|string, number|null), Object.is on union/any values and
    // indexing an `any` receiver as an array match Node/T0/D0/LIR/Clif.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-dynbox-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prog.ts");
    let src = r#"function kind(x: any): string { return typeof x; }
function first(x: any): any { return x[0]; }
function eq(x: number | string, y: number | string): boolean { return x === y; }
function same(x: any, y: any): boolean { return Object.is(x, y); }
console.log(kind(42));
console.log(kind("s"));
console.log(kind(true));
console.log(kind(null));
console.log(kind(undefined));
let a: number | string = 7;
let b: number | string = "x";
let n: number | null = null;
let m: number | null = 9;
console.log(typeof a);
console.log(typeof b);
console.log(typeof n);
console.log(typeof m);
console.log(a === 7);
console.log(a === "x");
console.log(b === "x");
console.log(b === 7);
console.log(n === null);
console.log(n === 9);
console.log(m === null);
console.log(m === 9);
console.log(eq(a, 7));
console.log(eq(b, "x"));
console.log(eq(a, "x"));
console.log(same(a, 7));
console.log(same(b, "x"));
console.log(same(a, b));
console.log(same(n, null));
console.log(same(m, 9));
console.log(same(1, 1));
console.log(same("x", "x"));
console.log(same(true, true));
console.log(same(undefined, undefined));
let arr: any = [4, 5, 6];
console.log(first(arr));
console.log(first(arr) === 4);
console.log(typeof first(arr));
console.log(kind(first(arr)));
"#;
    std::fs::write(&file, src).unwrap();
    let run_tier = |tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let t0 = run_tier("t0");
    assert_eq!(t0, run_tier("d0"));
    assert_eq!(t0, run_tier("lir"));
    assert_eq!(t0, run_tier("clif"));
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(t0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_coverage_flag_reports_functions_and_statements() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-cov-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cov.ts");
    std::fs::write(
        &file,
        "function used(x: number): number {\n  if (x > 0) { return x; }\n  return 0;\n}\nfunction unused(): number { return 1; }\nconsole.log(used(5));\n",
    )
    .unwrap();
    let plain = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "d0"])
        .output()
        .unwrap();
    assert!(plain.status.success());
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--coverage"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "coverage run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&plain.stdout),
        "coverage must not change program stdout"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("# D0 coverage"), "{stderr}");
    assert!(stderr.contains("functions: 2/3"), "{stderr}");
    assert!(stderr.contains("lines: 3/5"), "{stderr}");
    assert!(stderr.contains("fn used: calls=1"), "{stderr}");
    assert!(stderr.contains("fn unused: calls=0"), "{stderr}");
    assert!(stderr.contains("uncovered=["), "{stderr}");
    assert!(stderr.contains("uncovered_lines=[3]"), "{stderr}");
    assert!(stderr.contains("uncovered_lines=[5]"), "{stderr}");
    assert!(stderr.contains("source lines:"), "{stderr}");
    assert!(stderr.contains("line 3: miss"), "{stderr}");
    let bad = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "t0", "--coverage"])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("D0-only"));
    let unknown = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--coverage=xml"])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown coverage format"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_coverage_json_flag_reports_machine_readable_lines() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-covjson-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cov.ts");
    std::fs::write(
        &file,
        "function used(x: number): number {\n  if (x > 0) { return x; }\n  return 0;\n}\nfunction unused(): number { return 1; }\nconsole.log(used(5));\n",
    )
    .unwrap();
    for flag in ["--coverage=json", "--coverage-json"] {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", "d0", flag])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{flag} run: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "5\n");
        let report: serde_json::Value =
            serde_json::from_slice(&out.stderr).expect("coverage JSON must parse");
        assert_eq!(report["coverage"]["functions"]["covered"], 2);
        assert_eq!(report["coverage"]["functions"]["total"], 3);
        assert_eq!(report["coverage"]["lines"]["covered"], 3);
        assert_eq!(report["coverage"]["lines"]["total"], 5);
        let fns = report["functions"].as_array().expect("functions array");
        let used = fns.iter().find(|f| f["name"] == "used").expect("used row");
        assert_eq!(used["calls"], 1);
        assert_eq!(used["lines"]["covered"], 2);
        assert_eq!(used["lines"]["total"], 3);
        assert_eq!(used["uncovered_lines"], serde_json::json!([3]));
        let lines = report["source_lines"]
            .as_array()
            .expect("source_lines array");
        let line3 = lines.iter().find(|l| l["line"] == 3).expect("line 3 row");
        assert_eq!(line3["covered"], false);
        assert_eq!(line3["functions"], serde_json::json!(["used"]));
    }
    let bad = Command::new(bin)
        .args([
            "run",
            file.to_str().unwrap(),
            "--tier",
            "t0",
            "--coverage=json",
        ])
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("D0-only"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_coverage_html_flag_renders_source_annotations_and_output_file() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-covhtml-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("cov_html.ts");
    std::fs::write(
        &file,
        "function used(x: number): number {\n  if (x < 3 && x > 0) { return x; }\n  return 0;\n}\nfunction unused(): number { return 1; }\nconsole.log(used(2));\n",
    )
    .unwrap();
    let plain = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "d0"])
        .output()
        .unwrap();
    assert!(plain.status.success());
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--coverage=html"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "html coverage run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&plain.stdout),
        "html coverage must not change program stdout"
    );
    let html = String::from_utf8_lossy(&out.stderr);
    assert!(html.starts_with("<!doctype html>"), "{html}");
    assert!(html.contains("<title>D0 coverage - "), "{html}");
    assert!(html.contains("data-metric=\"lines\""), "{html}");
    assert!(html.contains("class=\"functions\""), "{html}");
    assert!(html.contains("class=\"source-view\""), "{html}");
    assert!(html.contains("class=\"line hit\""), "{html}");
    assert!(html.contains("class=\"line miss\""), "{html}");
    assert!(html.contains("&lt; 3 &amp;&amp; x &gt; 0"), "{html}");
    assert!(html.contains("</html>"), "{html}");

    let report_path = dir.join("coverage.html");
    let out = Command::new(bin)
        .args([
            "run",
            file.to_str().unwrap(),
            "--coverage-html",
            "--coverage-out",
            report_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "html coverage file run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "2\n");
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("<!doctype html>"),
        "report should go to the requested file"
    );
    let written = std::fs::read_to_string(&report_path).unwrap();
    assert!(written.starts_with("<!doctype html>"), "{written}");
    assert!(written.contains("class=\"line hit\""), "{written}");

    let report_eq = dir.join("coverage-eq.html");
    let out = Command::new(bin)
        .args([
            "run",
            file.to_str().unwrap(),
            "--coverage=html",
            &format!("--coverage-out={}", report_eq.display()),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        std::fs::read_to_string(&report_eq)
            .unwrap()
            .contains("</html>")
    );

    let no_cov = Command::new(bin)
        .args([
            "run",
            file.to_str().unwrap(),
            "--coverage-out",
            report_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(no_cov.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&no_cov.stderr).contains("requires --coverage"),
        "{}",
        String::from_utf8_lossy(&no_cov.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_profile_flag_reports_steps_ops_and_function_counts() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-prof-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("prof.ts");
    std::fs::write(
        &file,
        "function add(a: number, b: number): number { return a + b; }\nlet s: number = 0;\nfor (let i: number = 0; i < 4; i++) { s = add(s, i); }\nconsole.log(s);\n",
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "d0", "--profile"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "profile run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "6\n");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("D0 profile: steps="), "{stderr}");
    assert!(stderr.contains("ops: "), "{stderr}");
    assert!(stderr.contains("functions: "), "{stderr}");
    assert!(stderr.contains("add=4"), "{stderr}");
    assert!(stderr.contains("Call="), "{stderr}");
    assert!(stderr.contains("op summary: distinct="), "{stderr}");
    assert!(stderr.contains("hot ops: "), "{stderr}");
    assert!(stderr.contains("hot functions: "), "{stderr}");
    assert!(stderr.contains("add steps="), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave_structure_match_node() {
    // Residual D1 structural cases: try/finally union/array/function
    // returns and void fallthrough, VoidNum object fields and field-held
    // array widening (JSON omit-undefined), module-global/param nested
    // VoidNum rows and closure VoidNum returns, and Obj|Null union
    // returns/arguments. D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-wave-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function f(c) { try { return c ? 1 : "s"; } finally { console.log("fin"); } }
console.log(f(true)); console.log(f(false));
function g() { try { return "a".codePointAt(9); } finally { console.log("g"); } }
console.log(g()); console.log(typeof g());
function h() { try { return [1,2]; } finally { console.log("h"); } }
console.log(h()[1]);
function k() { let x = 5; try { return () => x; } finally { console.log("k"); } }
const gk = k(); console.log(gk());
function m(c) { if (c) return 5; }
console.log(m(true)); console.log(m(false));
function p(c) { try { if (c) return "a".codePointAt(9); return 5; } finally { console.log("p"); } }
console.log(p(true)); console.log(p(false));
"#,
        r#"function f() { const o = {a: "x".codePointAt(9)}; console.log(o.a); console.log(typeof o.a); o.a = 5; console.log(o.a); const r = {b: 1}; r.b = "y".codePointAt(9); console.log(r.b); console.log(r.b === undefined); console.log(JSON.stringify(r)); }
function g() { const o = {p: [1, 2]}; o.p[0] = "x".codePointAt(9); console.log(o.p[0]); console.log(o.p[0] === undefined); console.log(o.p[1]); console.log(JSON.stringify(o)); }
function h() { const o = {q: {b: 1}}; o.q.b = "z".codePointAt(9); console.log(o.q.b); }
f(); g(); h();
"#,
        r#"const r = [1, 2]; const a = [r];
function f() { a[0][0] = "a".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(r[0]); }
function fill(row) { row[0] = "b".codePointAt(9); console.log(row[0]); console.log(row[0] === undefined); }
function c1() { const x = [3,4]; fill(x); console.log(x[0]); console.log(x[1]); }
function cl() { const d = [[1,2]]; d[0][0] = "x".codePointAt(9); const g = () => d[0][0]; console.log(g()); console.log(typeof g()); }
f(); c1(); cl();
"#,
        r#"function mk(c) { const o = {x: 1}; if (c) return o; return null; }
function show(q) { console.log(q === null); if (q !== null) console.log(q.x); }
function f(c) { const o = mk(c); console.log(o === null); if (c) console.log(o.x); show(c ? {x: 2} : null); const r = {a: c ? {x: 3} : null}; show(r.a); }
f(true); f(false);
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave3_throws_match_node() {
    // Residual D1 throw/catch cases: Obj|Null union throws (same-fn,
    // cross-frame, rethrow, finally) and thrown function values (fresh
    // closures and memoized declarations, typeof/call/identity/print).
    // D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-wave3-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function f(c) { const o = {a: 1}; const q = c ? o : null; try { throw q; } catch (e) { console.log(e === null); if (e !== null) console.log(e.a); } }
f(true); f(false);
function boom(c) { const o = {a: 2}; throw c ? o : null; }
function caller(c) { try { boom(c); } catch (e) { console.log(e === null); if (e !== null) console.log(e.a); } }
caller(true); caller(false);
function g(c) { const o = {b: 3}; try { try { throw c ? o : null; } catch (e) { throw e; } } catch (e2) { console.log(e2 === null); if (e2 !== null) console.log(e2.b); } }
g(true); g(false);
function h(c) { const o = {d: 4}; try { try { throw c ? o : null; } finally { console.log("fin"); } } catch (e) { console.log(e === null); if (e !== null) console.log(e.d); } }
h(true); h(false);
"#,
        r#"function f() { const g = (x) => x + 1; try { throw g; } catch (e) { console.log(typeof e); console.log(e(41)); console.log(e === g); } }
f();
function hi() { return 3; }
function h() { try { throw hi; } catch (e) { console.log(e()); console.log(typeof e); console.log(e === hi); } }
h();
function boom() { const g = (x) => x + 5; throw g; }
function cross() { try { boom(); } catch (e) { console.log(typeof e); console.log(e(37)); } }
cross();
function boomHi() { throw hi; }
function crossHi() { try { boomHi(); } catch (e) { console.log(e()); console.log(e === hi); } }
crossHi();
function fin() { const g = (x) => x * 2; try { try { throw g; } finally { console.log("fin"); } } catch (e) { console.log(e(21)); } }
fin();
function show() { const g = () => 9; try { throw g; } catch (e) { console.log(e); } }
show();
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave3_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave3 case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave3 case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave3 case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave4_numstr_arrays_union_rows_throws_match_node() {
    // Residual D1 wave 4: NumStr-leaf arrays + JSON/join/search,
    // three-way Void|Num|Str union through captures/returns/object
    // JSON, module-global/call-result nested rows, and function-value
    // throws from call results and cross-frame rethrows. D1 must
    // agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-wave4-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function f(c) {
  const q = c ? 1 : "s";
  const a = [q, 2, "t"];
  console.log(a[0]); console.log(typeof a[0]);
  console.log(a.join("-"));
  console.log(JSON.stringify(a));
  console.log(a.indexOf("s"));
  console.log(a.includes(1));
  a[0] = c ? "z" : 3;
  console.log(a[0]); console.log(typeof a[0]);
  console.log(JSON.stringify(a));
  console.log(a.join("/"));
}
f(true); f(false);
function g(c) {
  const q = c === 0 ? "a".codePointAt(9) : (c === 1 ? 1 : "s");
  const a = [q, "x"];
  console.log(JSON.stringify(a));
  console.log(a.join("|"));
  console.log(typeof q);
  console.log(q === undefined);
}
g(0); g(1); g(2);
function h(c) { const a = [1, 2]; const q = c ? 3 : "x"; a[0] = q; console.log(JSON.stringify(a)); console.log(a.join(",")); console.log(typeof a[0]); }
h(true); h(false);
function mk(c) { return c ? [1, "s"] : [2, "t"]; }
function show(r) { console.log(r[0]); console.log(typeof r[1]); console.log(JSON.stringify(r)); console.log(r.join("-")); }
show(mk(true)); show(mk(false));
const m = [[1, "a"], ["b", 2]];
console.log(m[0][0]); console.log(typeof m[0][0]); console.log(JSON.stringify(m)); console.log(m.join(";"));
"#,
        r#"function mk(c) {
  const v = c === 0 ? "a".codePointAt(9) : (c === 1 ? 1 : "s");
  const g = () => v;
  return g;
}
console.log(mk(0)()); console.log(typeof mk(0)()); console.log(mk(0)() === undefined);
console.log(mk(1)()); console.log(typeof mk(1)());
console.log(mk(2)()); console.log(typeof mk(2)());
function mix(c) {
  const v = c === 0 ? "a".codePointAt(9) : (c === 1 ? 1 : "s");
  console.log(v); console.log(typeof v); console.log(v === undefined);
  const o = { x: v };
  console.log(JSON.stringify(o));
  return v;
}
console.log(mix(0)); console.log(typeof mix(0));
console.log(mix(1)); console.log(typeof mix(1));
console.log(mix(2)); console.log(typeof mix(2));
"#,
        r#"function mk3() { return [[1, 2]]; }
function f() { const a = mk3(); a[0][0] = "x".codePointAt(9); console.log(a[0][0] === undefined); console.log(a[0][1]); }
f();
function mk2() { return [1, 2]; }
const a = [mk2()];
function g2() { a[0][0] = "y".codePointAt(9); console.log(a[0][0] === undefined); console.log(a[0][1]); }
g2();
function mk4() { return [1, 2]; }
let r = mk4(); const b = [r];
function h() { b[0][0] = "z".codePointAt(9); console.log(b[0][0] === undefined); console.log(b[0][1]); }
h();
function mkc() { return (x) => x + 1; }
function boom() { throw mkc(); }
function c1() { try { boom(); } catch (e) { console.log(typeof e); console.log(e(41)); } }
c1();
function boom1() { throw (x) => x * 2; }
function boom2() { try { boom1(); } catch (e) { throw e; } }
function c2() { try { boom2(); } catch (e) { console.log(typeof e); console.log(e(21)); } }
c2();
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave4_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave4 case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave4 case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave4 case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave5_numstr_rows_captures_match_node() {
    // Residual D1 wave 5: NumStr widening across module-global
    // flat/nested rows and object-field arrays, parameter rows from
    // locals and non-last literal arguments, call-result rows (flat,
    // nested, identity), JSON of NumStr checked-get elements, captured
    // pair-backed parameter cells (VoidNum/NumStr/PhiBool unions),
    // Void+Str/Bool/Num/Void capture families, and PhiBool undefined
    // equality. D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-wave5-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"const ga = [1, 2];
const gh = [[1, 2]];
const go = { p: [1, 2] };
function fg(c) {
  ga[0] = c ? 3 : "x";
  gh[0][0] = c ? 4 : "y";
  go.p[0] = c ? 5 : "z";
  console.log(ga[0]); console.log(typeof ga[0]); console.log(JSON.stringify(ga));
  console.log(gh[0][0]); console.log(typeof gh[0][0]); console.log(JSON.stringify(gh));
  console.log(go.p[0]); console.log(typeof go.p[0]); console.log(JSON.stringify(go));
}
function fill(a, c) { a[0] = c ? 3 : "x"; console.log(a[0]); console.log(typeof a[0]); console.log(JSON.stringify(a)); console.log(a.join("-")); }
function fld(c) { const a = [1, 2]; fill(a, c); console.log(a[0]); }
function flit(c) { fill([1, 2], c); }
function nfill(a, c) { a[0][0] = c ? 3 : "x"; console.log(a[0][0]); console.log(typeof a[0][0]); console.log(JSON.stringify(a)); }
function nid(r) { return r; }
function nl(c) { const a = [1, 2]; a[0] = c ? 3 : "x"; console.log(JSON.stringify(a)); }
function gn(c) { const a = [[1, 2]]; a[0][0] = c ? 3 : "x"; console.log(JSON.stringify(a)); }
function mk() { return [1, 2]; }
function mk2() { return [[1, 2]]; }
function cr1(c) { const a = mk(); a[0] = c ? 3 : "x"; console.log(JSON.stringify(a)); }
function cr2(c) { nfill(mk2(), c); }
function cr3(c) { const a = [mk()]; a[0][0] = c ? 3 : "x"; console.log(JSON.stringify(a)); }
function rc(c) { const a = [c ? 1 : "s", 2]; console.log(JSON.stringify(a[0])); console.log(String(a[0])); console.log(a[0] === "s"); }
fg(true); fg(false); fld(true); fld(false); flit(true); flit(false);
nfill([[1,2]], true); nl(true); nl(false); gn(true); gn(false);
cr1(true); cr2(true); cr3(true); rc(true); rc(false);
"#,
        r#"function mk(v) { return () => { console.log(v); console.log(typeof v); console.log(v === undefined); }; }
mk("a".codePointAt(9))(); mk("s")();
mk("a".codePointAt(9))(); mk(1)();
function mb(v) { return () => { console.log(v); console.log(typeof v); }; }
mb(true)(); mb(false)(); mb(1)(); mb(undefined)();
function fb(c) { const q = c ? undefined : true; const g = () => { console.log(q); console.log(typeof q); console.log(q === undefined); }; g(); }
fb(true); fb(false);
function sv(c) { let x = c ? undefined : "s"; const g = () => { console.log(x); console.log(typeof x); }; g(); }
sv(true); sv(false);
function ms(v) { const g = () => { console.log(v); console.log(typeof v); }; return g; }
const g1 = ms("s"); const g2 = ms(1); g1(); g2();
"#,
        r#"function rc(c) { const a = [c ? 1 : "s", 2]; console.log(JSON.stringify(a[0])); console.log(String(a[0])); console.log(a[0] === "s"); console.log(typeof a[0]); }
rc(true); rc(false);
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave5_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave5 case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave5 case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave5 case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave6_unions_returns_json_arrcall_match_node() {
    // Residual D1 wave 6: Str|Bool, RegExp|Str and Null|Num capture/call
    // families, PhiBool function returns, JSON.stringify of every
    // checked-get element kind (OOB -> undefined), and ArrCall methods
    // on checked-get array results. D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-wave6-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function mk(v) { return () => { console.log(v); console.log(typeof v); console.log(v === "s"); console.log(v === true); console.log(!v); }; }
mk("s")(); mk(true)(); mk("ab")(); mk(false)();
function mk2(v) { return () => { console.log(typeof v); console.log(String(v)); console.log(v === "x"); console.log(!v); }; }
mk2(/a/g)(); mk2("x")();
function mk3(v) { return () => { console.log(v); console.log(typeof v); console.log(v === null); console.log(Object.is(v, null)); console.log(String(v)); console.log(!v); }; }
mk3(null)(); mk3(0)(); mk3(5)();
"#,
        r#"function r(c){ if(c) return "s"; return true; }
console.log(r(true)); console.log(typeof r(true)); console.log(r(false)); console.log(typeof r(false));
function rn(c){ if(c) return null; return 7; }
console.log(rn(true)); console.log(typeof rn(true)); console.log(rn(false)); console.log(typeof rn(false));
function rr(c){ return c ? /a/ : "s"; }
console.log(typeof rr(true)); console.log(String(rr(true))); console.log(rr(false)); console.log(typeof rr(false));
function s(v) { console.log(v); console.log(typeof v); }
s("s"); s(true);
function n(v) { console.log(v); console.log(typeof v); }
n(null); n(3);
function rx(v) { console.log(v); console.log(typeof v); }
rx(/a/); rx("s");
"#,
        r#"let g = null; g = 5; console.log(g); console.log(typeof g);
let h = "s"; h = true; console.log(h); console.log(typeof h);
let k = "x"; k = /a/; console.log(typeof k); console.log(String(k));
function reset() { g = null; h = false; k = "z"; }
reset(); console.log(g); console.log(h); console.log(k);
"#,
        r#"function f(c,i){ const a=[true,false]; return c && a[i]; }
console.log(f(true,0)); console.log(f(true,5)); console.log(f(false,0));
function g(c,i){ const a=[1,2]; return c && a[i]; }
console.log(g(true,0)); console.log(g(true,5)); console.log(g(false,0));
"#,
        r#"const a=["x","y"]; function f(i){ console.log(JSON.stringify(a[i])); } f(0); f(5);
const b=[true,false]; function g(i){ console.log(JSON.stringify(b[i])); } g(1); g(5);
const c=[1,2.5]; function h(i){ console.log(JSON.stringify(c[i])); } h(0); h(5);
const o=[{x:1},{x:2}]; function k(i){ console.log(JSON.stringify(o[i])); } k(0); k(5);
"#,
        r#"const rows=[[3,1],[2]];
function f(i){ console.log(rows[i].join(",")); console.log(rows[i].indexOf(1)); }
f(0); f(1);
try { rows[5].join(","); } catch (e) { console.log(e.name); console.log(e.message); }
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave6_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave6 case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave6 case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave6 case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave7_strnull_and_checked_get_edges_match_node() {
    // Residual D1 wave 7: pair-backed Str|Null across captures, params,
    // returns, locals, globals, equality/Object.is and JSON, plus
    // checked-get return edges (undefined OOB arms) and checked-get
    // regex method TypeError. D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-wave7-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function mk(v) { return () => { console.log(v); console.log(typeof v); console.log(v === null); console.log(Object.is(v, null)); console.log(String(v)); console.log(!v); }; }
mk("s")(); mk(null)();
function s(v){ console.log(v); console.log(typeof v); console.log(v === null); }
s("x"); s(null);
"#,
        r#"function r(c){ if (c) return null; return "y"; }
console.log(r(true)); console.log(typeof r(true)); console.log(r(false)); console.log(typeof r(false));
function f(c){ let v = c ? null : "z"; console.log(v); v = c ? "w" : null; console.log(v); console.log(JSON.stringify(v)); }
f(true); f(false);
"#,
        r#"let g = null; g = "x"; console.log(g); console.log(typeof g);
let h = "s"; h = null; console.log(h); console.log(typeof h);
function reset(){ g = null; h = "t"; }
reset(); console.log(g); console.log(h);
function cap(c){ const v = c ? "a" : null; const fn = () => { console.log(v); console.log(typeof v); }; fn(); }
cap(true); cap(false);
"#,
        r#"function ni(i){ const a=[1,2]; return a[i]; }
console.log(ni(0)); console.log(ni(5)); console.log(typeof ni(5));
function si(i){ const a=["x","y"]; return a[i]; }
console.log(si(0)); console.log(typeof si(0)); console.log(si(5)); console.log(typeof si(5));
function bi(i){ const a=[true,false]; return a[i]; }
console.log(bi(0)); console.log(typeof bi(0)); console.log(bi(5)); console.log(typeof bi(5));
"#,
        r#"const rx=[/a/, /b/];
function t(i){ return rx[i].test("a"); }
console.log(t(0)); console.log(t(1));
try { t(5); } catch (e) { console.log(e.name); console.log(e.message); }
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave7_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave7 case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave7 case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave7 case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d0_non_array_method_receiver_type_errors_match_node() {
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d0-methodrx-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("method_rx.js");
    std::fs::write(
        &file,
        r#"try { (5).join(","); } catch (e) { console.log(e.name); console.log(e.message); }
try { true.join(","); } catch (e) { console.log(e.name); console.log(e.message); }
try { (5).map(function (x) { return x; }); } catch (e) { console.log(e.name); }
try { /a/.join(","); } catch (e) { console.log(e.name); }
try { "abc".map(function (x) { return x; }); } catch (e) { console.log(e.name); console.log(e.message); }
try { "abc".join(","); } catch (e) { console.log(e.name); console.log(e.message); }
console.log("abc".indexOf("b"));
console.log("abc".concat("d"));
function f(x) { try { x.join(","); } catch (e) { console.log(e.name); } }
f(1); f(false);
"#,
    )
    .unwrap();
    let out = Command::new(bin)
        .args(["run", file.to_str().unwrap(), "--tier", "d0"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "d0: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let d0 = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        d0,
        "TypeError\n5.join is not a function\nTypeError\ntrue.join is not a function\nTypeError\nTypeError\nTypeError\n\"abc\".map is not a function\nTypeError\n\"abc\".join is not a function\n1\nabcd\nTypeError\nTypeError\n"
    );
    if let Some(node) = node_path() {
        let out = Command::new(node).arg(&file).output().unwrap();
        assert!(
            out.status.success(),
            "node: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(d0, String::from_utf8_lossy(&out.stdout));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_regexp_parity_match_node() {
    // D1 RegExp parity: exec capture splicing and non-participating
    // undefined, no-match null semantics for exec and global match,
    // function replacers, lastIndex/new RegExp, regex values across
    // globals/objects/arrays, and dynamic pattern/flags coercions.
    // D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-d1-regexp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function a() {
  const m = /(a)(x)?/.exec("ab");
  console.log(m.length);
  console.log(m[0]);
  console.log(m[1]);
  console.log(m[2]);
  console.log(m[2] === undefined);
  console.log(typeof m[2]);
  console.log(m.index);
  console.log(m.input);
}
function b() {
  console.log(/q/.exec("ab") === null);
  console.log(/q/.exec("ab") ? "t" : "f");
  console.log("ab".match(/q/g) === null);
  console.log("ab".match(/q/g) ? "t" : "f");
}
function c() {
  console.log("a1b2".match(/\d/g).join(","));
  console.log("ab".match(/(a)b/)[1]);
}
a(); b(); c();
"#,
        r#"function f1() {
  console.log("a1b2".replace(/\d/g, (m) => "[" + m + "]"));
  console.log("a1b".replace(/(x)?(\d)/, (m, a, b) => ((a === undefined) ? "u" : a) + ":" + b));
}
function f2() {
  console.log("abcdef".replace(/(b)(c)/, (m, p1, p2, off, str) => m + ":" + p1 + ":" + p2 + ":" + String(off) + ":" + str));
  console.log("abc".replace(/b/, () => 42));
}
let total = 0;
function add(m) { total = total + 1; return "*"; }
function f3() {
  console.log("ab".replace(/[ab]/g, add));
  console.log(total);
  console.log("a1b2".replaceAll(/\d/g, (m) => "-" + m));
}
f1(); f2(); f3();
"#,
        r#"const r = new RegExp("a+", "gi");
console.log(r.flags);
console.log(r.global);
console.log(r.test("AAA"));
r.lastIndex = 0;
console.log("aAa".match(r).join(","));
const p = "b";
console.log(new RegExp(p).source);
console.log(new RegExp(12).source);
console.log(new RegExp(true).source);
const o = {r: /(c)/};
console.log(o.r.exec("abc")[1]);
let g = /d/g;
console.log(g.test("dd"));
console.log(g.lastIndex);
const arr = [/e/, /f/i];
console.log(arr[1].flags);
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("regexp_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "regexp case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node regexp case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "regexp case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave8_union_and_regexp_metadata_parity() {
    // Wave 8: generic tagged unions (Str|Fn, Num+Str+Null, Bool|Obj)
    // across captures/params/returns/globals and RegExp hidden-metadata
    // behavior (JSON/search skip, global .index/.input undefined,
    // match arrays in fields/returns). D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-wave8-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function mk(c) { const fn = () => 1; const v = c ? "s" : fn; console.log(v); console.log(typeof v); console.log(!v); return v; }
mk(true); mk(false);
function show(v) { console.log(v); console.log(typeof v); console.log(v === "s"); }
show("s"); show(() => 2);
function ret(c) { if (c) return "x"; return () => 3; }
console.log(typeof ret(true)); console.log(typeof ret(false)); console.log(typeof ret(false));
let g = "a"; g = () => 4; console.log(typeof g); console.log(g);
"#,
        r#"function mk(c) { const v = c === 0 ? 1 : c === 1 ? "s" : null; const g = () => { console.log(v); console.log(typeof v); console.log(v === null); console.log(v === "s"); console.log(v === 1); console.log(JSON.stringify(v)); }; g(); }
mk(0); mk(1); mk(2);
function show(v) { console.log(v); console.log(typeof v); console.log(v === null); console.log(v === 1); }
show(1); show("a"); show(null);
function ret(c) { if (c === 0) return 1; if (c === 1) return "s"; return null; }
console.log(ret(0)); console.log(ret(1)); console.log(ret(2));
"#,
        r#"let g = true; g = {a: 1}; console.log(typeof g); console.log(g ? "t" : "f"); g = false; console.log(g); console.log(typeof g);
"#,
        r#"function f() {
  const m = /(a)(b)?/.exec("xa");
  console.log(m.length);
  console.log(JSON.stringify(m));
  console.log(m.indexOf("a"));
  console.log(m.includes("a"));
  console.log(m.includes("x"));
  console.log(m.indexOf("x"));
  console.log(m.indexOf("xa"));
}
f();
function g() {
  const m = "a1b2".match(/\d/g);
  console.log(m.index);
  console.log(m.input);
  console.log(JSON.stringify(m));
  console.log(m.indexOf("2"));
  console.log(m.includes("1"));
}
g();
function h() {
  const z = /q/.exec("ab");
  console.log(JSON.stringify(z));
  try { console.log(z.length); } catch (e) { console.log(e.name); }
}
h();
function mk() { return /b/.exec("ab"); }
function k() {
  const m = mk();
  console.log(m.index);
  console.log(m.input);
  console.log(JSON.stringify(m));
  console.log(m[0]);
}
k();
function mkz() { return /q/.exec("ab"); }
function kz() {
  const m = mkz();
  console.log(m === null);
  try { console.log(m.length); } catch (e) { console.log(e.name); }
}
kz();
function fo() {
  const o = {m: /b/.exec("ab")};
  console.log(o.m.index);
  console.log(JSON.stringify(o.m));
  const p = {m: /q/.exec("ab")};
  console.log(p.m === null);
  try { console.log(p.m.length); } catch (e) { console.log(e.name); }
}
fo();
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave8_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave8 case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave8 case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave8 case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn d1_residual_wave9_union_fn_regexp_parity() {
    // Wave 9: generic union function-arm calls/equality and
    // undefined/function JSON serialization, RegExp named-groups
    // callback argument, runtime single-param function replacers,
    // replaceAll non-global TypeError, and u/v empty-match code-point
    // advancement. D1 must agree with D0 and Node.
    let bin = env!("CARGO_BIN_EXE_anagama");
    let dir = std::env::temp_dir().join(format!("anagama-wave9-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sources = [
        r#"function f(c) {
  const fn = (x) => x + 1;
  const v = c ? fn : "s";
  console.log(typeof v);
  if (typeof v === "function") console.log(v(4));
  console.log(v === fn);
  console.log(v === "s");
}
f(true); f(false);
function mk(c) { const k = 2; const fn = (x) => x + k; const v = c ? fn : "s"; if (typeof v === "function") console.log(v(3)); console.log(v === "s"); }
mk(true); mk(false);
function j(c) { const v = c === 0 ? 3 : c === 1 ? undefined : () => 1; console.log(JSON.stringify(v)); console.log(JSON.stringify(v) === undefined); }
j(0); j(1); j(2);
"#,
        r#"function a1() {
  console.log("ab".replace(/(?<x>[a-z])(?<y>\d)?/, (m, x, y, off, s, g) => JSON.stringify(g) + ":" + (g.y === undefined) + ":" + x + ":" + (y === undefined)));
}
function a2() {
  console.log("a1b".replace(/(?<x>[a-z])(?<y>\d)?/g, (m, x, y, off, s, g) => g.x + g.y));
}
function a3() {
  console.log("a".replace(/(?<x>a)/, (m, x, off, s, g) => g.x + m + x + String(off) + s));
}
a1(); a2(); a3();
"#,
        r#"function u1() { console.log("\u{1F600}".replace(/(?:)/gu, "-")); }
function u2() { console.log("\u{1F600}".replace(/(?=.)/gu, "-")); }
function u3() { console.log("a\u{1F600}b".replace(/(?:)/gu, "-")); }
u1(); u2(); u3();
"#,
        r#"function e1() {
  try { console.log("aaa".replaceAll(/a/, (m) => "b")); } catch (e) { console.log(e.name); console.log(e.message); }
}
function e2() {
  try { console.log("aaa".replaceAll(/a/, "b")); } catch (e) { console.log(e.name); }
}
function e3() {
  const p = "\\d";
  console.log("a1b2".replace(new RegExp(p, "g"), (m) => "[" + m + "]"));
}
function e4() {
  const p = "\\d";
  console.log("a1b2".replace(new RegExp(p), (m) => "[" + m + "]"));
}
e1(); e2(); e3(); e4();
"#,
    ];
    let run_tier = |file: &std::path::Path, tier: &str| {
        let out = Command::new(bin)
            .args(["run", file.to_str().unwrap(), "--tier", tier])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "--tier {tier} {}: {}",
            file.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for (i, src) in sources.iter().enumerate() {
        let file = dir.join(format!("wave9_{i}.js"));
        std::fs::write(&file, src).unwrap();
        let d1 = run_tier(&file, "d1");
        let d0 = run_tier(&file, "d0");
        assert_eq!(d1, d0, "wave9 case {i}: d1 vs d0");
        if let Some(node) = node_path() {
            let out = Command::new(node).arg(&file).output().unwrap();
            assert!(
                out.status.success(),
                "node wave9 case {i}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                d1,
                String::from_utf8_lossy(&out.stdout),
                "wave9 case {i}: d1 vs node"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
