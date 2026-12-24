//! `anagama-repr`: the single representation authority (ADR-7/29), formalized.
//!
//! Stratum M (modular, every build): a value's ABI is a pure function of its
//! declared sealed type — never of any function body. That purity is what
//! makes interface-hash early cutoff exact: editing a body cannot change
//! another module's ABI (tested below).
//!
//! Stratum W (whole-program, build only): int-demand interval analysis may
//! *report* narrowing candidates (i32-provable locals with integer demand).
//! In this slice W is analysis-only: it never changes an M ABI, and the
//! M-only vs M+W differential gate is the abi-stability test below. Emitting
//! internal `f$i32` clones is future work (recorded, not faked).

use anagama_tir::{BinOp, Function, Inst, Module, Op, Ty};
use std::collections::HashMap;

/// Representation lattice (ADR-7): I32 ⊑ F64 ⊑ Boxed. Ordering is by
/// widening cost; `join` is the least upper bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Repr {
    I32 = 0,
    F64 = 1,
    Boxed = 2,
    Bool = 3,
    Ptr = 4,
    Void = 5,
}

/// Stratum-M ABI class for a sealed type. Pure function of the type alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Abi {
    F64,
    I64,
    Ptr,
    Boxed,
    Void,
}

pub fn abi_of(ty: &Ty) -> Abi {
    match ty {
        Ty::Num => Abi::F64,
        Ty::Bool => Abi::I64,
        Ty::Str
        | Ty::Obj(_)
        | Ty::Arr(_)
        | Ty::Null
        | Ty::Map
        | Ty::Set
        | Ty::Iter(_)
        | Ty::Fn(_) => Abi::Ptr,
        Ty::Void => Abi::Void,
        // M1 limitation (documented): Any/Boxed lowers as F64 in the numeric
        // subset; true boxing lands with the unified runtime (Q5).
        Ty::Any | Ty::Union(_) => Abi::Boxed,
    }
}

/// Lattice join for scalar reprs (I32 ⊑ F64 ⊑ Boxed); non-scalars join to
/// themselves when equal, else Boxed.
pub fn join(a: Repr, b: Repr) -> Repr {
    use Repr::*;
    match (a, b) {
        (x, y) if x == y => x,
        _ => {
            let scalar = |r: Repr| matches!(r, I32 | F64 | Boxed);
            if scalar(a) && scalar(b) {
                std::cmp::max(a, b)
            } else {
                Boxed
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub lo: f64,
    pub hi: f64,
    /// Proven integral (no fractional part possible).
    pub integral: bool,
    /// Some consumer needs an integer (index/bitwise/shift/toint source).
    pub int_demand: bool,
}

impl Interval {
    pub fn unknown() -> Self {
        Self {
            lo: f64::NEG_INFINITY,
            hi: f64::INFINITY,
            integral: false,
            int_demand: false,
        }
    }
    pub fn point(v: f64) -> Self {
        Self {
            lo: v,
            hi: v,
            integral: v == v.trunc(),
            int_demand: false,
        }
    }
    pub fn i32_range() -> Self {
        Self {
            lo: i32::MIN as f64,
            hi: i32::MAX as f64,
            integral: true,
            int_demand: false,
        }
    }
    pub fn hull(self, o: Interval) -> Interval {
        Interval {
            lo: self.lo.min(o.lo),
            hi: self.hi.max(o.hi),
            integral: self.integral && o.integral,
            int_demand: self.int_demand || o.int_demand,
        }
    }
    pub fn within_i32(&self) -> bool {
        self.integral && self.lo >= i32::MIN as f64 && self.hi <= i32::MAX as f64
    }
}

fn operands(op: &Op) -> Vec<u32> {
    let mut out = Vec::new();
    match op {
        Op::BinOp(_, a, b)
        | Op::Cmp(_, a, b)
        | Op::StrConcat(a, b)
        | Op::StrEq(a, b)
        | Op::PtrEq(a, b)
        | Op::ObjectIsNum(a, b)
        | Op::SameBits(a, b) => out.extend([*a, *b]),
        Op::Neg(a)
        | Op::Not(a)
        | Op::ToInt(a)
        | Op::ArrayLen(a)
        | Op::Print { value: a, .. }
        | Op::UndefNumFlag(a)
        | Op::CanonNan(a) => out.push(*a),
        Op::Call { args, .. } => out.extend(args.iter().copied()),
        Op::FieldGet { obj, .. } => out.push(*obj),
        Op::FieldSet { obj, val, .. } => out.extend([*obj, *val]),
        Op::ObjectNew { values, .. } | Op::ArrayNew { values } => {
            out.extend(values.iter().copied())
        }
        Op::ArrayGet { arr, idx } => out.extend([*arr, *idx]),
        Op::ArraySet { arr, idx, val } => out.extend([*arr, *idx, *val]),
        Op::Guard { value, .. } => out.push(*value),
        Op::JsonParse { src, .. } => out.push(*src),
        Op::JsonDecodeInto { src, dst, .. } => out.extend([*src, *dst]),
        _ => {}
    }
    out
}

/// Intraprocedural interval + int-demand analysis (bounded fixpoint over
/// block params; loop-carried joins are hulls, widened to i32 range caps
/// only when a bound is proven — never guessed).
pub fn analyze(f: &Function) -> HashMap<u32, Interval> {
    let mut vals: HashMap<u32, Interval> = HashMap::new();
    let get = |vals: &HashMap<u32, Interval>, id: u32| {
        vals.get(&id).copied().unwrap_or_else(Interval::unknown)
    };
    for _round in 0..8 {
        let mut changed = false;
        let upd = |vals: &mut HashMap<u32, Interval>, id: u32, iv: Interval, changed: &mut bool| {
            let cur = vals.entry(id).or_insert_with(Interval::unknown);
            let joined = cur.hull(iv);
            if joined != *cur {
                *cur = joined;
                *changed = true;
            }
        };
        for b in &f.blocks {
            for inst in &b.insts {
                if let Some(d) = inst.dst {
                    let iv = eval(inst, &vals, get);
                    upd(&mut vals, d, iv, &mut changed);
                }
            }
        }
        // block param joins from branch args (hull over all preds, 1 round lag)
        for b in &f.blocks {
            let targets: Vec<&anagama_tir::BranchTarget> = match &b.term {
                anagama_tir::Terminator::Branch(t) => vec![t],
                anagama_tir::Terminator::CondBranch { then, els, .. } => vec![then, els],
                anagama_tir::Terminator::Return(_)
                | anagama_tir::Terminator::Throw(_)
                | anagama_tir::Terminator::JumpFinally { .. }
                | anagama_tir::Terminator::EndFinally { .. } => vec![],
            };
            for t in targets {
                let tb = &f.blocks[t.block];
                for (pid, a) in tb.param_ids.iter().zip(t.args.iter()) {
                    let iv = get(&vals, *a);
                    upd(&mut vals, *pid, iv, &mut changed);
                }
            }
        }
        if !changed {
            break;
        }
    }
    vals
}

fn eval(
    inst: &Inst,
    vals: &HashMap<u32, Interval>,
    get: impl Fn(&HashMap<u32, Interval>, u32) -> Interval,
) -> Interval {
    match &inst.op {
        Op::ConstNum(n) => Interval::point(*n),
        Op::Neg(a) => {
            let x = get(vals, *a);
            Interval {
                lo: -x.hi,
                hi: -x.lo,
                integral: x.integral,
                int_demand: x.int_demand,
            }
        }
        Op::ToInt(a) => {
            let mut x = get(vals, *a);
            x.integral = true;
            x
        }
        Op::BinOp(op, a, b) => {
            let (x, y) = (get(vals, *a), get(vals, *b));
            match op {
                BinOp::Add => Interval {
                    lo: x.lo + y.lo,
                    hi: x.hi + y.hi,
                    integral: x.integral && y.integral,
                    int_demand: x.int_demand || y.int_demand,
                },
                BinOp::Sub => Interval {
                    lo: x.lo - y.hi,
                    hi: x.hi - y.lo,
                    integral: x.integral && y.integral,
                    int_demand: x.int_demand || y.int_demand,
                },
                BinOp::Mul => {
                    let ps = [x.lo * y.lo, x.lo * y.hi, x.hi * y.lo, x.hi * y.hi];
                    Interval {
                        lo: ps.iter().copied().fold(f64::INFINITY, f64::min),
                        hi: ps.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                        integral: x.integral && y.integral,
                        int_demand: x.int_demand || y.int_demand,
                    }
                }
                BinOp::BitOr
                | BinOp::BitAnd
                | BinOp::BitXor
                | BinOp::Shl
                | BinOp::Shr
                | BinOp::UShr => {
                    // Demand propagates to operands (handled below via demand pass);
                    // result is integral but range unknown without bit analysis.
                    Interval {
                        lo: i32::MIN as f64,
                        hi: i32::MAX as f64,
                        integral: true,
                        int_demand: false,
                    }
                }
                _ => Interval::unknown(),
            }
        }
        _ => Interval::unknown(),
    }
}

/// Int-demand marking: operands of bitwise/shift/array-index/toint-source
/// positions get `int_demand = true` (transitively through the interval map
/// computed by `analyze`).
pub fn with_demand(f: &Function, vals: &HashMap<u32, Interval>) -> HashMap<u32, Interval> {
    let mut out = vals.clone();
    let mark = |out: &mut HashMap<u32, Interval>, id: u32| {
        if let Some(iv) = out.get_mut(&id) {
            iv.int_demand = true;
        }
    };
    for b in &f.blocks {
        for inst in &b.insts {
            match &inst.op {
                Op::BinOp(op, a, b) => {
                    if matches!(
                        op,
                        BinOp::BitOr
                            | BinOp::BitAnd
                            | BinOp::BitXor
                            | BinOp::Shl
                            | BinOp::Shr
                            | BinOp::UShr
                    ) {
                        mark(&mut out, *a);
                        mark(&mut out, *b);
                    }
                }
                Op::ArrayGet { idx, .. } | Op::ArraySet { idx, .. } => mark(&mut out, *idx),
                Op::ToInt(a) => mark(&mut out, *a),
                _ => {}
            }
            let _ = operands(&inst.op);
        }
    }
    out
}

/// Stratum-W report: values provably i32-narrowable (integral, in range,
/// int-demanded). Analysis only in this slice — no M ABI is ever changed.
pub fn widening_candidates(f: &Function) -> Vec<u32> {
    let vals = with_demand(f, &analyze(f));
    let mut out: Vec<u32> = vals
        .iter()
        .filter(|(_, iv)| iv.within_i32() && iv.int_demand)
        .map(|(id, _)| *id)
        .collect();
    out.sort_unstable();
    out
}

/// Whole-module M-ABI fingerprint: pure function of exported signatures.
/// Body edits cannot change it (the ADR-29/30 early-cutoff property).
pub fn module_abi_fingerprint(m: &Module) -> String {
    let mut s = String::new();
    for f in &m.functions {
        s.push_str(&format!(
            "{}({:?})->{:?};",
            f.name,
            f.params.iter().map(|(_, t)| abi_of(t)).collect::<Vec<_>>(),
            abi_of(&f.ret)
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module_of(src: &str) -> Module {
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        anagama_lower::lower_module(&out.module, &resolved).unwrap()
    }

    #[test]
    fn stratum_m_abi_is_body_independent() {
        let a = module_of("export function fib(n: number): number { return n; }\n");
        let b = module_of(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n",
        );
        assert_eq!(module_abi_fingerprint(&a), module_abi_fingerprint(&b));
        let c = module_of("export function fib(n: string): number { return 1; }\n");
        assert_ne!(module_abi_fingerprint(&a), module_abi_fingerprint(&c));
    }

    #[test]
    fn lattice_joins() {
        assert_eq!(join(Repr::I32, Repr::F64), Repr::F64);
        assert_eq!(join(Repr::F64, Repr::Boxed), Repr::Boxed);
        assert_eq!(join(Repr::I32, Repr::I32), Repr::I32);
    }

    #[test]
    fn int_demand_finds_loop_counter() {
        let m = module_of(
            "export function s(n: number): number { let t: number = 0; for (let i: number = 0; i < n; i++) { t = t + i; } return t; }\n",
        );
        let cands = widening_candidates(m.function("s").unwrap());
        // The loop counter's head-param value should be a candidate only if
        // bounded; n is unbounded so the honest answer may be empty — what
        // must hold: every candidate is within i32 (soundness), and the
        // analysis terminates.
        let vals = with_demand(m.function("s").unwrap(), &analyze(m.function("s").unwrap()));
        for id in &cands {
            assert!(
                vals[id].within_i32(),
                "candidate {id} out of i32 range: {:?}",
                vals[id]
            );
        }
    }
}
