//! Deterministic zero-bug soak and cross-tier differential campaign.
//!
//! Generates bounded programs over the supported sealed/dynamic surface and
//! compares the semantic oracle T0 (TIR interpreter), D0 (bytecode VM) and D1
//! (boxed AOT LIR reference VM) output for every seed. T0-compatible programs
//! are type annotated and use the sealed subset; dynamic-only constructs
//! (async, regex, JSON, heterogeneous unions) compare D0 and D1. Every
//! generator is seeded and bounded: no clocks, no host I/O, no unbounded
//! recursion.

use anagama_syntax::ForOfLowering;
use std::panic::{AssertUnwindSafe, catch_unwind};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(6364136223846793005).wrapping_add(1))
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 11
    }

    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }

    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo) as u64)) as i64
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items[self.below(items.len() as u32) as usize]
    }

    fn coin(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

struct TierOutcome {
    ok: bool,
    output: Vec<String>,
    error: String,
}

fn hard_parse_errors(out: &anagama_syntax::ParseOutcome) -> Vec<String> {
    out.errors
        .iter()
        .filter(|e| !e.contains("ADR-30"))
        .cloned()
        .collect()
}

fn run_t0(src: &str) -> Result<TierOutcome, String> {
    let tir = anagama_driver::compile_tir_source(src).map_err(|e| e.join("; "))?;
    let r = anagama_driver::run_t0_module(&tir, "main", &[], None);
    Ok(match r {
        Ok((_, output)) => TierOutcome {
            ok: true,
            output,
            error: String::new(),
        },
        Err(e) => TierOutcome {
            ok: false,
            output: Vec::new(),
            error: e,
        },
    })
}

fn run_d0(src: &str) -> Result<TierOutcome, String> {
    let parsed = anagama_syntax::parse_source(src);
    let hard = hard_parse_errors(&parsed);
    if !hard.is_empty() {
        return Err(format!("D0 parse: {hard:?}"));
    }
    let module = anagama_lower_dyn::lower_dyn(&parsed.module).map_err(|e| e.join("; "))?;
    let mut vm = anagama_lower_dyn::DynVm::new(&module);
    let r = vm.call("main", &[]);
    let output = vm.output.clone();
    Ok(match r {
        Ok(_) => TierOutcome {
            ok: true,
            output,
            error: String::new(),
        },
        Err(e) => TierOutcome {
            ok: false,
            output,
            error: e,
        },
    })
}

fn run_d1(src: &str) -> Result<TierOutcome, String> {
    let parsed = anagama_syntax::parse_source_with_for_of(src, ForOfLowering::IndexLoop);
    let hard = hard_parse_errors(&parsed);
    if !hard.is_empty() {
        return Err(format!("D1 parse: {hard:?}"));
    }
    let module = anagama_lower_dyn::lower_dyn(&parsed.module).map_err(|e| e.join("; "))?;
    let lir = anagama_lower_dyn::d1::lower_dyn_to_lir(&module)?;
    anagama_lir::validate(&lir).map_err(|e| format!("D1 invalid LIR: {e:?}"))?;
    let mut vm = anagama_lir::RefVm::new(&lir).with_step_limit(50_000);
    let r = vm.call("main", &[]);
    let output = vm.output.clone();
    Ok(match r {
        Ok(_) => TierOutcome {
            ok: true,
            output,
            error: String::new(),
        },
        Err(e) => TierOutcome {
            ok: false,
            output,
            error: e,
        },
    })
}

fn run_tier_or_panic(
    tier: &str,
    src: &str,
    label: &str,
    f: impl FnOnce(&str) -> Result<TierOutcome, String>,
) -> TierOutcome {
    catch_unwind(AssertUnwindSafe(|| f(src)))
        .unwrap_or_else(|_| panic!("{label}: {tier} panicked\n{src}"))
        .unwrap_or_else(|e| panic!("{label}: {tier} failed: {e}\n{src}"))
}

fn assert_three_tiers(src: &str, label: &str) {
    let t0 = run_tier_or_panic("T0", src, label, run_t0);
    let d0 = run_tier_or_panic("D0", src, label, run_d0);
    let d1 = run_tier_or_panic("D1", src, label, run_d1);
    assert!(t0.ok, "{label}: T0 runtime error: {}\n{src}", t0.error);
    assert!(d0.ok, "{label}: D0 runtime error: {}\n{src}", d0.error);
    assert!(d1.ok, "{label}: D1 runtime error: {}\n{src}", d1.error);
    assert_eq!(
        t0.output, d0.output,
        "{label}: T0/D0 output mismatch\n{src}\nT0={:?}\nD0={:?}",
        t0.output, d0.output
    );
    assert_eq!(
        t0.output, d1.output,
        "{label}: T0/D1 output mismatch\n{src}\nT0={:?}\nD1={:?}",
        t0.output, d1.output
    );
}

fn assert_d0_d1(src: &str, label: &str) {
    let d0 = run_tier_or_panic("D0", src, label, run_d0);
    let d1 = run_tier_or_panic("D1", src, label, run_d1);
    assert!(d0.ok, "{label}: D0 runtime error: {}\n{src}", d0.error);
    assert!(d1.ok, "{label}: D1 runtime error: {}\n{src}", d1.error);
    assert_eq!(
        d0.output, d1.output,
        "{label}: D0/D1 output mismatch\n{src}\nD0={:?}\nD1={:?}",
        d0.output, d1.output
    );
}

fn gen_core_program(rng: &mut Rng) -> String {
    let n = rng.range(-40, 40);
    let m = rng.range(2, 17);
    let bound = rng.range(2, 9);
    let flag = rng.coin();
    let s = rng.pick(&["alpha", "beta", "gamma", "x", ""]);
    let op = rng.pick(&["+", "-", "*", "%"]);
    let obj_x = rng.range(-9, 20);
    let delta = [1, 2, 3, 5][rng.below(4) as usize];
    format!(
        r#"const flag: boolean = {flag};
const s: string = "{s}";
let acc: number = {n};
const list: number[] = [1, 2, 3];
const obj: {{ x: number; y: string }} = {{ x: {obj_x}, y: "tag" }};
function step(i: number, v: number): number {{
  const d: number = i % 3;
  if (d === 0) {{ return v + i; }}
  if (d === 1) {{ return v - (i % 5); }}
  return v * 2 - 1;
}}
for (let i: number = 0; i < {bound}; i++) {{
  acc = acc {op} {m};
  if (acc > 1000) {{ acc = acc - 997; }}
  acc = step(i, acc);
  if (i % 2 === 0) {{ obj.x = obj.x + {delta}; }} else {{ obj.y = obj.y + s; }}
  list[i % 3] = i;
}}
let k: number = 0;
while (k < {bound}) {{
  k = k + 1;
  if (k === 3) {{ continue; }}
  acc = acc + list[k % 3];
}}
try {{
  if (flag && acc % 2 === 0) {{ throw new Error("even:" + String(acc)); }}
  acc = acc + 1;
}} catch (e: any) {{
  console.log(e.message);
  acc = acc - 1;
}} finally {{
  acc = acc + {delta};
}}
console.log(acc);
console.log(s);
console.log(obj.x);
console.log(obj.y);
console.log(list.length);
console.log(list.join(","));
function pick(c: boolean): any {{
  if (c) {{ return {n}; }}
  return "{s}";
}}
console.log(pick(true));
console.log(pick(false));
console.log(typeof pick(true));
console.log(typeof pick(false));
"#,
    )
}

fn gen_object_array_program(rng: &mut Rng) -> String {
    let a = rng.range(-9, 30);
    let b = rng.range(1, 9);
    let i = rng.below(3);
    format!(
        r#"const nums: number[] = [{a}, {b}, {a} + {b}];
nums[0] = nums[0] + {b};
nums[{i}] = nums[{i}] * 2;
console.log(nums.length);
const first: number = nums[0];
console.log(first);
console.log(nums.join("|"));
const strs: string[] = ["s", "t", "u"];
strs[1] = "x";
console.log(strs.length);
console.log(strs.join(","));
const obj: any = {{ a: {a}, b: "s", c: {b} }};
obj.a = obj.a + 1;
console.log(obj.a);
console.log(obj.b);
console.log(obj.c);
console.log(Object.keys(obj).join(","));
const hom: {{ x: number; y: number }} = {{ x: 1, y: 2 }};
console.log(Object.keys(hom).join(","));
console.log(Object.values(hom).join(","));
const box: {{ v: number }} = {{ v: {a} }};
function bump(o: {{ v: number }}): number {{ o.v = o.v + 1; return o.v; }}
console.log(bump(box));
console.log(box.v);
"#,
    )
}

fn gen_closure_program(rng: &mut Rng) -> String {
    let base = rng.range(-10, 20);
    let step = rng.range(1, 7);
    let k = rng.range(1, 6);
    let s = rng.pick(&["a", "xy", "hello"]);
    format!(
        r#"function make(start: number, tag: string): any {{
  let n: number = start;
  return (x: number): string => {{ n = n + x; return tag + ":" + String(n); }};
}}
const c1 = make({base}, "{s}");
const c2 = make({base}, "b");
console.log(c1({step}));
console.log(c1({k}));
console.log(c2({step}));
console.log(c1 === c1);
console.log(c1 === c2);
function apply(fn: any, x: number): number {{ return fn(x); }}
console.log(apply((v: number): number => v * 2 + 1, {step}));
function outer(a: number): any {{
  let count: number = 0;
  function inner(b: number): number {{
    count = count + 1;
    return a * b + count;
  }}
  return inner;
}}
const f = outer({k});
console.log(f({step}));
console.log(f({step}));
console.log(f(2));
function counter(): any {{
  let n: number = 0;
  return function (): number {{ n = n + 1; return n; }};
}}
const tick = counter();
console.log(tick());
console.log(tick());
"#
    )
}

fn gen_exception_program(rng: &mut Rng) -> String {
    let n = rng.range(1, 9);
    let k = rng.range(0, 5);
    format!(
        r#"function run(n: number, k: number): number {{
  let side: number = 0;
  function f(v: number): any {{
    try {{
      if (v === k) {{ throw new Error("hit" + String(v)); }}
      if (v % 2 === 0) {{ return v * 2; }}
      throw new Error("odd");
    }} catch (e: any) {{
      return e.message;
    }} finally {{
      side = side + 1;
    }}
  }}
  for (let i: number = 0; i < n; i++) {{
    console.log(f(i));
  }}
  let out: string = "";
  for (let i: number = 0; i < 6; i++) {{
    try {{
      if (i === 2) {{ continue; }}
      if (i === 4) {{ break; }}
      out = out + String(i);
    }} finally {{
      out = out + ".";
    }}
  }}
  console.log(out);
console.log(side);
  try {{
    try {{
      throw new TypeError("inner");
    }} catch (e: any) {{
      console.log(e.name);
console.log(e.message);
      throw new RangeError("outer");
    }} finally {{
      console.log("inner-finally");
    }}
  }} catch (e: any) {{
    console.log(e.name);
console.log(e.message);
  }}
  try {{ throw 1; }} finally {{ return 7; }}
  let caught: number = 0;
  for (let i: number = 0; i < 4; i++) {{
    try {{
      if (i === 1 || i === 3) {{ throw new Error("t" + String(i)); }}
      caught = caught + i;
    }} catch (e: any) {{
      caught = caught + 10;
    }}
  }}
  console.log(caught);
  try {{
    if (n > 0) {{ throw new Error("a"); }}
    throw new Error("b");
  }} catch (e: any) {{
    console.log(e.message);
  }}
}}
function tryBoom(): void {{
  function boom(v: number): number {{
    if (v === 1) {{ throw new Error("boom"); }}
    return v;
  }}
  try {{ console.log(boom(1)); }} catch (e: any) {{ console.log(e.message); }}
  console.log(boom(2));
}}
console.log(run({n}, {k}));
tryBoom();
"#
    )
}

fn gen_async_program(rng: &mut Rng) -> String {
    let bound = rng.range(1, 5);
    let k = rng.range(0, 4);
    let n = rng.range(-5, 9);
    format!(
        r#"async function work(n) {{
  let total = {n};
  for (let i = 0; i < {bound}; i++) {{
    await Promise.resolve(i);
    if (i === {k}) {{
      try {{ throw new Error("k" + i); }} catch (e) {{ total = total - e.message.length; }}
      continue;
    }}
    total = total + i * 2;
  }}
  return total;
}}
async function failer(flag) {{
  try {{
    await 0;
    if (flag) {{ throw new Error("bad"); }}
    return "ok";
  }} catch (e) {{
    return "caught:" + e.message;
  }} finally {{
    console.log("fin", flag);
  }}
}}
console.log("sync");
queueMicrotask(() => console.log("micro"));
Promise.resolve({k}).then((v) => console.log("then", v + 1));
Promise.all([Promise.resolve(1), 2, work(3)]).then((a) => console.log("all", a.join(",")));
Promise.allSettled([Promise.resolve(1), Promise.reject("r")]).then((a) => console.log("settled", a.length));
work({n}).then((v) => console.log("work", v));
failer(true).then((v) => console.log("failer-true", v));
failer(false).then((v) => console.log("failer-false", v));
"#
    )
}

fn gen_regex_program(rng: &mut Rng) -> String {
    let patterns = &[
        "a+", "(a|ab)+c", "\\d+", "[a-z]+", "a.c", "^ab", "b$", "a*?b", "(a)(b)", "x",
    ];
    let subjects = &["ab", "aab", "aaabc", "abc123", "zzab", "", "xy"];
    let flags = ["", "g", "i", "gi", "u"];
    let pat = patterns[rng.below(patterns.len() as u32) as usize];
    let subj = subjects[rng.below(subjects.len() as u32) as usize];
    let flag = flags[rng.below(flags.len() as u32) as usize];
    let repl = rng.pick(&["X", "$&!", ""]);
    let pat_lit = serde_json::to_string(pat).unwrap();
    let subj_lit = serde_json::to_string(subj).unwrap();
    let flag_lit = serde_json::to_string(flag).unwrap();
    format!(
        r#"function go() {{
  const pat = {pat_lit};
  const subj = {subj_lit};
  const flags = {flag_lit};
  try {{
    const r = new RegExp(pat, flags);
    console.log(r.source);
    console.log(r.flags);
    console.log(r.test(subj));
    const m = r.exec(subj);
    console.log(m ? m.join(",") : "null");
    console.log(subj.replace(r, {repl_lit}));
    console.log(subj.match(r) ? subj.match(r).join("|") : "null");
    console.log(subj.split(r).join("/"));
  }} catch (e) {{ console.log(e.name); }}
  const lit = /([a-z]+)(\d*)/;
  console.log(lit.test(subj));
  console.log(lit.source.length);
  console.log("abc".replace(/b/, "X"));
  console.log("a,b,c".split(/,/).join("/"));
}}
go();
"#,
        repl_lit = serde_json::to_string(repl).unwrap()
    )
}

fn gen_json_program(rng: &mut Rng) -> String {
    let a = rng.range(-5, 20);
    let s = rng.pick(&["x", "hello", "", "a\"b", "line\nbreak"]);
    format!(
        r#"function go() {{
  const v = {{ a: {a}, s: {s:?}, arr: [1, 2, 3], nested: {{ n: {a} }} }};
  const text = JSON.stringify(v);
  console.log(text);
  console.log(JSON.stringify([1, 2, 3]));
  console.log(JSON.stringify({{ k: {{ inner: [1, 2] }} }}));
}}
go();
"#,
    )
}

fn gen_mixed_program(rng: &mut Rng) -> String {
    let n = rng.range(-20, 20);
    let count = rng.range(1, 4);
    let mut entries = Vec::new();
    for i in 0..count {
        entries.push(format!("{{ id: {i}, label: \"r{i}\", n: {} }}", i + 1));
    }
    format!(
        r#"function go() {{
  const records = [{}];
  const text = JSON.stringify(records);
  console.log(text);
  let sum = {n};
  for (let i = 0; i < records.length; i++) {{
    sum = sum + records[i].id + records[i].n;
  }}
  console.log(sum);
  console.log(records[0].label);
}}
go();
"#,
        entries.join(", ")
    )
}

fn gen_union_program(rng: &mut Rng) -> String {
    let n = rng.range(-9, 20);
    let flag = rng.coin();
    let s = rng.pick(&["s", "tag", ""]);
    format!(
        r#"function pick(c: boolean, v: number): any {{
  if (c) {{ return v; }}
  return "{s}";
}}
function run(c: boolean, v: number): void {{
  const a: any = c ? v : "{s}";
  const arr: any[] = [a, "t"];
  console.log(arr.join("-"));
  const obj: any = {{ x: a }};
  console.log(obj.x);
  console.log(typeof obj.x);
  const g = function (): any {{ return a; }};
  console.log(g());
  console.log(typeof g());
  console.log(pick(c, v));
  console.log(typeof pick(c, v));
  if (c) {{ console.log(a === v); }} else {{ console.log(a === "{s}"); }}
}}
run({flag}, {n});
run({notflag}, {n});
"#,
        notflag = !flag
    )
}

fn gen_loop_program(rng: &mut Rng) -> String {
    let a = rng.range(-9, 20);
    let b = rng.range(1, 9);
    let bound = rng.range(2, 7);
    format!(
        r#"function drive(): void {{
  const list: number[] = [{a}, {b}, {a} + {b}];
  let acc: number = 0;
  for (const v of list) {{
    acc = acc + v;
  }}
  console.log(acc);
  for (let i: number = 0; i < {bound}; i++) {{
    let j: number = 0;
    while (j < 3) {{
      j = j + 1;
      if (j === 2) {{ continue; }}
      acc = acc + i * j;
    }}
    if (i === {bound} - 1) {{ break; }}
  }}
  console.log(acc);
  let d: number = 0;
  do {{
    d = d + 1;
    acc = acc + d;
  }} while (d < 3);
  console.log(acc);
  function fact(n: number): number {{ return n < 2 ? 1 : n * fact(n - 1); }}
  console.log(fact(5));
}}
"#
    )
}

fn gen_json_parse_program(rng: &mut Rng) -> String {
    let a = rng.range(-5, 20);
    let b = rng.range(1, 9);
    let s = rng.pick(&["x", "hello", "", "a\"b", "line\nbreak"]);
    let doc = serde_json::json!({
        "a": a,
        "arr": [1, 2, 3],
        "s": s,
        "nested": { "n": b },
    });
    let text = serde_json::to_string(&doc).unwrap();
    let src_lit = serde_json::to_string(&text).unwrap();
    format!(
        r#"function go() {{
  const src = {src_lit};
  const p = JSON.parse(src);
  console.log(p.a);
  console.log(p.s);
  console.log(p.arr[2]);
  console.log(p.nested.n);
  const text = JSON.stringify(p, null, 2);
  console.log(text);
  const q = JSON.parse(src, (k, x) => typeof x === "number" ? x + 1 : x);
  console.log(q.a);
  console.log(q.nested.n);
  console.log(JSON.stringify(q.arr));
}}
go();
"#
    )
}

fn gen_program(kind: u32, rng: &mut Rng) -> String {
    let body = match kind % 6 {
        0 => gen_core_program(rng),
        1 => gen_object_array_program(rng),
        2 => gen_closure_program(rng),
        3 => gen_exception_program(rng),
        4 => {
            let inner = gen_union_program(rng);
            return format!("{inner}\n");
        }
        _ => gen_loop_program(rng),
    };
    format!("function drive(): void {{\n{body}\n}}\ndrive();\n")
}

fn case_count() -> u64 {
    std::env::var("ANAGAMA_SOAK_CASES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120)
}

#[test]
fn soak_cross_tier_differential() {
    let total = case_count();
    for seed in 0..total {
        let mut rng = Rng::new(0x5A17_0000 ^ seed);
        let kind = (seed % 6) as u32;
        let src = gen_program(kind, &mut rng);
        assert_three_tiers(&src, &format!("case {seed} kind {kind}"));
    }
}

#[test]
fn soak_dynamic_d0_d1_differential() {
    let total = (case_count() / 3).max(24);
    for seed in 0..total {
        let mut rng = Rng::new(0x9E37_0000 ^ seed);
        let src = match seed % 3 {
            0 => gen_regex_program(&mut rng),
            1 => gen_json_program(&mut rng),
            _ => gen_mixed_program(&mut rng),
        };
        assert_d0_d1(&src, &format!("dynamic case {seed}"));
    }
}

#[test]
fn soak_async_d0_determinism() {
    let total = (case_count() / 4).max(16);
    for seed in 0..total {
        let mut rng = Rng::new(0xA5A5_0000 ^ seed);
        let src = gen_async_program(&mut rng);
        let first = run_tier_or_panic("D0", &src, &format!("async case {seed}"), run_d0);
        let second = run_tier_or_panic("D0", &src, &format!("async case {seed}"), run_d0);
        assert!(
            first.ok,
            "async case {seed}: D0 error: {}\n{src}",
            first.error
        );
        assert_eq!(
            first.output, second.output,
            "async case {seed}: nondeterministic D0 output\n{src}"
        );
    }
}

/// Fixed-seed regression for D1 try/catch lowering: every throw site in a
/// try body must dispatch to the same catch handler (the handler stack is
/// simulated per leader range, so a throw cannot pop it for later sites).
#[test]
fn reg_d1_multiple_throws_dispatch_to_catch() {
    let src = r#"function f(v: number): any {
  try {
    if (v === 0) { throw new Error("hit"); }
    if (v % 2 === 0) { return v * 2; }
    throw new Error("odd");
  } catch (e) { return e.message; }
}
console.log(f(1));
console.log(f(2));
console.log(f(0));
"#;
    assert_three_tiers(src, "reg_d1_multiple_throws");
}

/// Fixed-seed regression for T0's RT-heap object fields: an `any`/union
/// value stored in an object field must round-trip with its runtime kind
/// instead of decoding as Void or raw pointer bits.
#[test]
fn reg_t0_any_object_field_roundtrip() {
    let src = r#"function run(c: boolean, v: number): void {
  const a: any = c ? v : "s";
  const obj: any = { x: a };
  console.log(obj.x);
  const box: any = { y: 0 };
  box.y = a;
  console.log(box.y);
}
run(true, 15);
run(false, 15);
"#;
    assert_three_tiers(src, "reg_t0_any_object_field");
}

#[test]
fn soak_parser_tir_lir_invariants() {
    const SEEDS: &[&str] = &[
        "const x = 1 + 2; console.log(x);\n",
        "function f(a: number): number { return a * 2; } console.log(f(4));\n",
        "class A { m() { return 1; } } new A().m();\n",
        "try { throw new Error(\"x\"); } catch (e) { console.log(e.message); } finally { }\n",
        "const r = /a[\\u{1F600}]/u; r.test(\"a\");\n",
        "const o = {a: 1, b: [true, null]}; JSON.stringify(o);\n",
        "async function f() { await 0; return 1; } f().then((v) => console.log(v));\n",
        "for (const v of [1, 2, 3]) { console.log(v); } for (let i = 0; i < 2; i++) {}\n",
        "const f = (x: number): number => x + 1; const g = (y: number): number => f(y);\n",
        "let s = \"\"; for (let i = 0; i < 4; i++) { try { if (i === 2) continue; s = s + i; } finally { s = s + \".\"; } }\n",
    ];
    const CHARS: &[char] = &[
        '{', '}', '(', ')', '[', ']', ';', ',', ':', '.', '"', '\'', '`', '\\', '/', '*', '+', '-',
        '=', '<', '>', '!', '?', '$', '#', '@', '_', ' ', '\n', '\t', '\0', '\u{1}', '\u{feff}',
        'é', '💥', '0', '1', 'a', 'x', 'f', 'u', 'n', 'r', 'e', 't',
    ];
    for seed in 0..300u64 {
        let mut rng = Rng::new(0xFA22_5A17 ^ seed);
        let base = SEEDS[(seed as usize) % SEEDS.len()];
        let mut chars: Vec<char> = base.chars().collect();
        let edits = 1 + rng.below(5);
        for _ in 0..edits {
            match rng.below(3) {
                0 => {
                    let at = rng.below(chars.len() as u32 + 1) as usize;
                    chars.insert(at, CHARS[rng.below(CHARS.len() as u32) as usize]);
                }
                1 if !chars.is_empty() => {
                    let at = rng.below(chars.len() as u32) as usize;
                    chars.remove(at);
                }
                _ if !chars.is_empty() => {
                    let at = rng.below(chars.len() as u32) as usize;
                    chars[at] = CHARS[rng.below(CHARS.len() as u32) as usize];
                }
                _ => {}
            }
        }
        let src: String = chars.into_iter().collect();
        let run = catch_unwind(AssertUnwindSafe(|| {
            let a = anagama_syntax::parse_source(&src);
            let _ = anagama_syntax::parse_source_keep_await(&src);
            let _ = anagama_syntax::parse_source_with_for_of(&src, ForOfLowering::IndexLoop);
            let _ = anagama_syntax::parse_source_with_for_of(&src, ForOfLowering::NativeProtocol);
            let hard = hard_parse_errors(&a);
            if hard.is_empty() {
                if let Ok(tir) = anagama_driver::compile_tir_source(&src) {
                    anagama_tir::validate(&tir)
                        .unwrap_or_else(|e| panic!("seed {seed}: TIR invalid {e:?}\n{src}"));
                    if let Ok(lir) = anagama_lir::lower_module(&tir) {
                        anagama_lir::validate(&lir).unwrap_or_else(|e| {
                            panic!("seed {seed}: sealed LIR invalid {e:?}\n{src}")
                        });
                    }
                }
                if let Ok(m) = anagama_lower_dyn::lower_dyn(&a.module)
                    && let Ok(lir) = anagama_lower_dyn::d1::lower_dyn_to_lir(&m)
                {
                    anagama_lir::validate(&lir)
                        .unwrap_or_else(|e| panic!("seed {seed}: D1 LIR invalid {e:?}\n{src}"));
                }
            }
        }));
        assert!(
            run.is_ok(),
            "seed {seed}: parser/TIR/LIR invariant panic on {src:?}"
        );
    }
}

#[test]
fn soak_runtime_reentry_and_determinism() {
    let total = (case_count() / 6).max(16);
    for seed in 0..total {
        let mut rng = Rng::new(0xD37E_0000 ^ seed);
        let src = gen_program((seed % 6) as u32, &mut rng);
        let label = format!("reentry case {seed}");
        let t0a = run_tier_or_panic("T0", &src, &label, run_t0);
        let t0b = run_tier_or_panic("T0", &src, &label, run_t0);
        let d0a = run_tier_or_panic("D0", &src, &label, run_d0);
        let d0b = run_tier_or_panic("D0", &src, &label, run_d0);
        let d1a = run_tier_or_panic("D1", &src, &label, run_d1);
        let d1b = run_tier_or_panic("D1", &src, &label, run_d1);
        assert!(t0a.ok && d0a.ok && d1a.ok, "{label}: runtime error\n{src}");
        assert_eq!(
            t0a.output, t0b.output,
            "{label}: T0 nondeterministic\n{src}"
        );
        assert_eq!(
            d0a.output, d0b.output,
            "{label}: D0 nondeterministic\n{src}"
        );
        assert_eq!(
            d1a.output, d1b.output,
            "{label}: D1 nondeterministic\n{src}"
        );

        let mut drng = Rng::new(0xD37E_1000 ^ seed);
        let dsrc = match seed % 3 {
            0 => gen_regex_program(&mut drng),
            1 => gen_json_program(&mut drng),
            _ => gen_mixed_program(&mut drng),
        };
        let d0a = run_tier_or_panic("D0", &dsrc, &label, run_d0);
        let d0b = run_tier_or_panic("D0", &dsrc, &label, run_d0);
        let d1a = run_tier_or_panic("D1", &dsrc, &label, run_d1);
        let d1b = run_tier_or_panic("D1", &dsrc, &label, run_d1);
        assert!(d0a.ok && d1a.ok, "{label}: dynamic runtime error\n{dsrc}");
        assert_eq!(
            d0a.output, d0b.output,
            "{label}: D0 dynamic nondeterministic\n{dsrc}"
        );
        assert_eq!(
            d1a.output, d1b.output,
            "{label}: D1 dynamic nondeterministic\n{dsrc}"
        );
    }
}

#[test]
fn soak_d0_async_json_parse_determinism() {
    let total = (case_count() / 4).max(16);
    for seed in 0..total {
        let mut rng = Rng::new(0x1504_0000 ^ seed);
        let src = if seed % 2 == 0 {
            gen_json_parse_program(&mut rng)
        } else {
            gen_async_program(&mut rng)
        };
        let label = format!("d0-determinism case {seed}");
        let a = run_tier_or_panic("D0", &src, &label, run_d0);
        let b = run_tier_or_panic("D0", &src, &label, run_d0);
        assert!(a.ok, "{label}: D0 error {}\n{src}", a.error);
        assert_eq!(a.output, b.output, "{label}: nondeterministic\n{src}");
    }
}
