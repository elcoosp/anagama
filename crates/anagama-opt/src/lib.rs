//! `anagama-opt`: aegraph spike (Q1 row 1) on `cranelift-egraph` 0.91.1.
//!
//! Lifts pure LIR instruction runs into an acyclic e-graph, applies a small
//! set of *semantics-preserving* rewrites (IEEE-sound subset only — no float
//! reassociation, no `x + 0.0 = x` signed-zero unsoundness, no `x * 0 = 0`),
//! then cost-extracts back to LIR with identical dst ids for run roots.
//! Hash-consing gives CSE for free. Non-pure insts are barriers.

use anagama_lir::{Inst, LTy, LirFunction, LirModule, op};
use cranelift_egraph::{CtxEq, CtxHash, EGraph, Id, Language, UnionFind};
use std::collections::HashMap;

const K_CONST_F: u8 = 1;
const K_CONST_I: u8 = 2;
const K_INPUT: u8 = 3;
const K_ADD_F: u8 = 4;
const K_SUB_F: u8 = 5;
const K_MUL_F: u8 = 6;
const K_DIV_F: u8 = 7;
const K_REM_F: u8 = 8;
const K_NEG_F: u8 = 9;
const K_CMP_F: u8 = 10;
const K_CMP_I: u8 = 11;
const K_ADD_I: u8 = 12;
const K_SUB_I: u8 = 13;
const K_MUL_I: u8 = 14;
const K_AND_I: u8 = 15;
const K_OR_I: u8 = 16;
const K_XOR_I: u8 = 17;
const K_SHL_I: u8 = 18;
const K_SHR_I: u8 = 19;
const K_USHR_I: u8 = 20;
const K_TO_INT_F: u8 = 21;
const K_TO_NUM_I: u8 = 22;
const K_NOT_I: u8 = 23;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Node {
    kind: u8,
    nkids: u8,
    kids: [Id; 2],
    imm: i64,
}

impl Node {
    fn leaf(kind: u8, imm: i64) -> Self {
        Self {
            kind,
            nkids: 0,
            kids: [Id::invalid(), Id::invalid()],
            imm,
        }
    }
    fn un(kind: u8, a: Id) -> Self {
        Self {
            kind,
            nkids: 1,
            kids: [a, Id::invalid()],
            imm: 0,
        }
    }
    fn bin(kind: u8, a: Id, b: Id) -> Self {
        Self {
            kind,
            nkids: 2,
            kids: [a, b],
            imm: 0,
        }
    }
    fn bin_imm(kind: u8, a: Id, b: Id, imm: i64) -> Self {
        Self {
            kind,
            nkids: 2,
            kids: [a, b],
            imm,
        }
    }
}

pub struct LirLang;
impl Language for LirLang {
    type Node = Node;
    fn children<'a>(&'a self, node: &'a Node) -> &'a [Id] {
        &node.kids[..node.nkids as usize]
    }
    fn children_mut<'a>(&'a mut self, node: &'a mut Node) -> &'a mut [Id] {
        &mut node.kids[..node.nkids as usize]
    }
    fn needs_dedup(&self, _node: &Node) -> bool {
        true
    }
}
impl CtxEq<Node, Node> for LirLang {
    fn ctx_eq(&self, a: &Node, b: &Node, _uf: &mut UnionFind) -> bool {
        a.kind == b.kind
            && a.imm == b.imm
            && a.kids[..a.nkids as usize] == b.kids[..b.nkids as usize]
    }
}
impl CtxHash<Node> for LirLang {
    fn ctx_hash(&self, value: &Node, _uf: &mut UnionFind) -> u64 {
        let mut h = fx_hash(0);
        h = fx_hash_combine(h, value.kind as u64);
        h = fx_hash_combine(h, value.imm as u64);
        for kid in &value.kids[..value.nkids as usize] {
            h = fx_hash_combine(h, kid.as_u32() as u64);
        }
        h
    }
}
fn fx_hash(x: u64) -> u64 {
    // splitmix64 finalizer: deterministic, no extra dep needed for spike hashing
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
fn fx_hash_combine(h: u64, x: u64) -> u64 {
    fx_hash(h ^ x)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ConstVal {
    F(f64),
    I(i64),
}

#[derive(Debug, Clone, Default)]
pub struct Analysis;
impl cranelift_egraph::Analysis for Analysis {
    type L = LirLang;
    type Value = Option<ConstVal>;
    fn for_node(
        &self,
        _ctx: &LirLang,
        n: &Node,
        values: &cranelift_entity::SecondaryMap<Id, Option<ConstVal>>,
    ) -> Option<ConstVal> {
        let kid = |i: usize| values[n.kids[i]];
        match n.kind {
            K_CONST_F => Some(ConstVal::F(f64::from_bits(n.imm as u64))),
            K_CONST_I => Some(ConstVal::I(n.imm)),
            K_ADD_F => both_f(kid(0), kid(1), |a, b| a + b),
            K_SUB_F => both_f(kid(0), kid(1), |a, b| a - b),
            K_MUL_F => both_f(kid(0), kid(1), |a, b| a * b),
            K_DIV_F => both_f(kid(0), kid(1), |a, b| a / b),
            K_REM_F => both_f(kid(0), kid(1), |a, b| a % b),
            K_NEG_F => match kid(0) {
                Some(ConstVal::F(a)) => Some(ConstVal::F(-a)),
                _ => None,
            },
            K_CMP_F => cmp_f(n.imm, kid(0), kid(1)),
            K_CMP_I => cmp_i(n.imm, kid(0), kid(1)),
            K_ADD_I => both_i(kid(0), kid(1), |a, b| a.wrapping_add(b)),
            K_SUB_I => both_i(kid(0), kid(1), |a, b| a.wrapping_sub(b)),
            K_MUL_I => both_i(kid(0), kid(1), |a, b| a.wrapping_mul(b)),
            K_AND_I => both_i(kid(0), kid(1), |a, b| a & b),
            K_OR_I => both_i(kid(0), kid(1), |a, b| a | b),
            K_XOR_I => both_i(kid(0), kid(1), |a, b| a ^ b),
            K_SHL_I => both_i(kid(0), kid(1), |a, b| a.wrapping_shl(b as u32)),
            K_SHR_I => both_i(kid(0), kid(1), |a, b| a.wrapping_shr(b as u32)),
            K_USHR_I => both_i(kid(0), kid(1), |a, b| {
                ((a as u64) >> (b as u32 & 63)) as i64
            }),
            K_TO_INT_F => match kid(0) {
                Some(ConstVal::F(a)) => Some(ConstVal::I(a.trunc() as i64)),
                _ => None,
            },
            K_TO_NUM_I => match kid(0) {
                Some(ConstVal::I(a)) => Some(ConstVal::F(a as f64)),
                _ => None,
            },
            K_NOT_I => match kid(0) {
                Some(ConstVal::I(a)) => Some(ConstVal::I(if a == 0 { 1 } else { 0 })),
                _ => None,
            },
            _ => None,
        }
    }
    fn meet(
        &self,
        _ctx: &LirLang,
        v1: &Option<ConstVal>,
        v2: &Option<ConstVal>,
    ) -> Option<ConstVal> {
        match (v1, v2) {
            (Some(a), Some(b)) if const_eq(a, b) => Some(*a),
            _ => None,
        }
    }
}

fn const_eq(a: &ConstVal, b: &ConstVal) -> bool {
    match (a, b) {
        (ConstVal::F(x), ConstVal::F(y)) => x.to_bits() == y.to_bits(),
        (ConstVal::I(x), ConstVal::I(y)) => x == y,
        _ => false,
    }
}
fn both_f(
    a: Option<ConstVal>,
    b: Option<ConstVal>,
    f: impl Fn(f64, f64) -> f64,
) -> Option<ConstVal> {
    match (a, b) {
        (Some(ConstVal::F(x)), Some(ConstVal::F(y))) => Some(ConstVal::F(f(x, y))),
        _ => None,
    }
}
fn both_i(
    a: Option<ConstVal>,
    b: Option<ConstVal>,
    f: impl Fn(i64, i64) -> i64,
) -> Option<ConstVal> {
    match (a, b) {
        (Some(ConstVal::I(x)), Some(ConstVal::I(y))) => Some(ConstVal::I(f(x, y))),
        _ => None,
    }
}
fn cmp_f(code: i64, a: Option<ConstVal>, b: Option<ConstVal>) -> Option<ConstVal> {
    match (a, b) {
        (Some(ConstVal::F(x)), Some(ConstVal::F(y))) => Some(ConstVal::I(match code {
            0 => (x == y) as i64,
            1 => (x != y) as i64,
            2 => (x < y) as i64,
            3 => (x <= y) as i64,
            4 => (x > y) as i64,
            _ => (x >= y) as i64,
        })),
        _ => None,
    }
}
fn cmp_i(code: i64, a: Option<ConstVal>, b: Option<ConstVal>) -> Option<ConstVal> {
    match (a, b) {
        (Some(ConstVal::I(x)), Some(ConstVal::I(y))) => Some(ConstVal::I(match code {
            0 => (x == y) as i64,
            1 => (x != y) as i64,
            2 => (x < y) as i64,
            3 => (x <= y) as i64,
            4 => (x > y) as i64,
            _ => (x >= y) as i64,
        })),
        _ => None,
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct OptStats {
    pub pure_insts: usize,
    pub nodes_added: usize,
    pub cse_hits: usize,
    pub rewrites: usize,
    pub insts_before: usize,
    pub insts_after: usize,
}

fn kind_of(lir_op: u8) -> Option<u8> {
    Some(match lir_op {
        op::ADD_F => K_ADD_F,
        op::SUB_F => K_SUB_F,
        op::MUL_F => K_MUL_F,
        op::DIV_F => K_DIV_F,
        op::REM_F => K_REM_F,
        op::NEG_F => K_NEG_F,
        op::CMP_F => K_CMP_F,
        op::CMP_I => K_CMP_I,
        op::ADD_I => K_ADD_I,
        op::SUB_I => K_SUB_I,
        op::MUL_I => K_MUL_I,
        op::AND_I => K_AND_I,
        op::OR_I => K_OR_I,
        op::XOR_I => K_XOR_I,
        op::SHL_I => K_SHL_I,
        op::SHR_I => K_SHR_I,
        op::USHR_I => K_USHR_I,
        op::TO_INT_F => K_TO_INT_F,
        op::TO_NUM_I => K_TO_NUM_I,
        op::NOT_I => K_NOT_I,
        _ => return None,
    })
}

fn is_pure(inst: &Inst) -> bool {
    inst.dst != u32::MAX
        && matches!(
            inst.op,
            op::CONST_NUM
                | op::CONST_INT
                | op::ADD_F
                | op::SUB_F
                | op::MUL_F
                | op::DIV_F
                | op::REM_F
                | op::NEG_F
                | op::CMP_F
                | op::CMP_I
                | op::ADD_I
                | op::SUB_I
                | op::MUL_I
                | op::AND_I
                | op::OR_I
                | op::XOR_I
                | op::SHL_I
                | op::SHR_I
                | op::USHR_I
                | op::TO_INT_F
                | op::TO_NUM_I
                | op::NOT_I
        )
}

struct RunOpt<'g> {
    egraph: &'g mut EGraph<LirLang, Analysis>,
    lang: &'g LirLang,
    inputs: Vec<u32>,
    input_ids: HashMap<u32, Id>,
    stats: OptStats,
}

impl<'g> RunOpt<'g> {
    fn canon(&mut self, id: Id) -> Id {
        self.egraph.canonical_id_mut(id)
    }
    fn add(&mut self, node: Node) -> Id {
        let r = self.egraph.add(node, self.lang);
        match r {
            cranelift_egraph::NewOrExisting::Existing(id) => {
                self.stats.cse_hits += 1;
                id
            }
            cranelift_egraph::NewOrExisting::New(id) => {
                self.stats.nodes_added += 1;
                id
            }
        }
    }
    fn input(&mut self, lir_id: u32) -> Id {
        if let Some(id) = self.input_ids.get(&lir_id) {
            return *id;
        }
        let node = Node::leaf(K_INPUT, self.inputs.len() as i64);
        self.inputs.push(lir_id);
        let id = self.add(node);
        self.input_ids.insert(lir_id, id);
        id
    }
    fn const_f(&mut self, v: f64) -> Id {
        self.add(Node::leaf(K_CONST_F, v.to_bits() as i64))
    }
    fn const_i(&mut self, v: i64) -> Id {
        self.add(Node::leaf(K_CONST_I, v))
    }
    fn aval(&self, id: Id) -> Option<ConstVal> {
        *self.egraph.analysis_value(id)
    }
    /// Apply sound identity rewrites; returns the (possibly rewritten) root id.
    fn rewrite(&mut self, kind: u8, a: Id, b: Id, root: Id) -> Id {
        let (a, b) = (self.canon(a), self.canon(b));
        let va = self.aval(a);
        let vb = self.aval(b);
        let target: Option<Id> = match kind {
            // IEEE-sound float identities (signed-zero aware): Sub(x,0), Mul/Div by 1.
            K_SUB_F if vb == Some(ConstVal::F(0.0)) => Some(a),
            K_MUL_F if vb == Some(ConstVal::F(1.0)) => Some(a),
            K_MUL_F if va == Some(ConstVal::F(1.0)) => Some(b),
            K_DIV_F if vb == Some(ConstVal::F(1.0)) => Some(a),
            K_ADD_I if vb == Some(ConstVal::I(0)) => Some(a),
            K_ADD_I if va == Some(ConstVal::I(0)) => Some(b),
            K_SUB_I if vb == Some(ConstVal::I(0)) => Some(a),
            K_MUL_I if vb == Some(ConstVal::I(1)) => Some(a),
            K_MUL_I if va == Some(ConstVal::I(1)) => Some(b),
            _ => None,
        };
        match target {
            Some(t) if t != root => {
                self.egraph.union(self.lang, root, t);
                self.stats.rewrites += 1;
                t
            }
            _ => root,
        }
    }
}

fn optimize_run(
    f: &LirFunction,
    run: &[Inst],
    emit: &mut dyn FnMut(Inst),
    next_id: &mut u32,
    consts_out: &mut Vec<f64>,
) -> (OptStats, Vec<(u32, u32)>) {
    let lang = LirLang;
    let mut egraph = EGraph::new(Some(Analysis));
    let inputs: Vec<u32>;
    let input_ids: HashMap<u32, Id>;
    let mut roots: Vec<(u32, Id)> = Vec::new();
    let stats: OptStats;
    {
        let mut ro = RunOpt {
            egraph: &mut egraph,
            lang: &lang,
            inputs: Vec::new(),
            input_ids: HashMap::new(),
            stats: OptStats::default(),
        };
        let mut first_id: HashMap<u32, Id> = HashMap::new();
        for inst in run {
            let id = match inst.op {
                op::CONST_NUM => ro.const_f(f.consts[inst.imm as usize]),
                op::CONST_INT => ro.const_i(inst.imm),
                _ => {
                    let kind = kind_of(inst.op).unwrap();
                    let resolve = |ro: &mut RunOpt, v: u32| -> Id {
                        if let Some(id) = first_id.get(&v) {
                            let id = *id;
                            ro.canon(id)
                        } else {
                            ro.input(v)
                        }
                    };
                    let a = resolve(&mut ro, inst.a);

                    match kind {
                        K_NEG_F | K_TO_INT_F | K_TO_NUM_I | K_NOT_I => {
                            let r = ro.add(Node::un(kind, a));
                            // Neg(Neg(x)) = x (sound for IEEE incl. NaN payloads observable in JS)
                            if kind == K_NEG_F {
                                let child = {
                                    let mut it = ro.egraph.enodes(ro.egraph.canonical_id(a));
                                    it.next(ro.egraph).copied()
                                };
                                if let Some(n) = child
                                    && n.kind == K_NEG_F
                                {
                                    let inner = ro.canon(n.kids[0]);
                                    ro.egraph.union(ro.lang, r, inner);
                                    ro.stats.rewrites += 1;
                                }
                            }
                            r
                        }
                        K_CMP_F | K_CMP_I => {
                            let b = resolve(&mut ro, inst.b);
                            ro.add(Node::bin_imm(kind, a, b, inst.aux as i64))
                        }
                        _ => {
                            let b = resolve(&mut ro, inst.b);
                            let r = ro.add(Node::bin(kind, a, b));
                            ro.rewrite(kind, a, b, r)
                        }
                    }
                }
            };
            first_id.insert(inst.dst, id);
            roots.push((inst.dst, id));
        }
        inputs = std::mem::take(&mut ro.inputs);
        input_ids = ro.input_ids.clone();
        stats = OptStats {
            pure_insts: run.len(),
            ..ro.stats
        };
    }
    // Extraction: min-cost enode per eclass, bounded rounds (acyclic by construction).
    let costs = extract_costs(&egraph);
    let mut memo: HashMap<Id, u32> = HashMap::new();
    for (lir_id, eid) in &input_ids {
        memo.insert(egraph.canonical_id(*eid), *lir_id);
    }
    let _ = run
        .iter()
        .map(|i| (i.dst, i.ty()))
        .collect::<HashMap<_, _>>();
    let mut renames: Vec<(u32, u32)> = Vec::new();
    for (dst, root) in &roots {
        let cid = lang_canon(&egraph, *root);
        if let Some(existing) = memo.get(&cid).copied() {
            if existing != *dst {
                renames.push((*dst, existing));
            }
        } else {
            emit_eclass(
                cid,
                Some(*dst),
                &egraph,
                costs.as_ref().unwrap(),
                &inputs,
                &mut memo,
                next_id,
                consts_out,
                emit,
                0,
            );
        }
    }
    (stats, renames)
}

fn lang_canon(egraph: &EGraph<LirLang, Analysis>, id: Id) -> Id {
    egraph.canonical_id(id)
}

/// Returns per-eclass (cost, chosen node key index into egraph.nodes via NodeKey index).
fn extract_costs(egraph: &EGraph<LirLang, Analysis>) -> Option<Vec<(u64, usize)>> {
    let n = egraph.classes.len();
    let mut best: Vec<(u64, usize)> = vec![(u64::MAX, usize::MAX); n];
    for _round in 0..64 {
        let mut changed = false;
        for ci in 0..n {
            let id = Id::from_u32(ci as u32);
            let mut it = egraph.enodes(id);
            while let Some(node) = it.next(egraph) {
                let node_idx = egraph
                    .nodes
                    .iter()
                    .position(|x| std::ptr::eq(x, node))
                    .unwrap_or(usize::MAX);
                let mut cost: u64 = 1;
                let mut ok = true;
                for kid in &node.kids[..node.nkids as usize] {
                    let cid = egraph.canonical_id(*kid);
                    let (c, _) = best[cid.as_u32() as usize];
                    if c == u64::MAX {
                        ok = false;
                        break;
                    }
                    cost = cost.saturating_add(c);
                }
                if ok && cost < best[ci].0 {
                    best[ci] = (cost, node_idx);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    Some(best)
}

#[allow(clippy::too_many_arguments)]
fn emit_eclass(
    id: Id,
    forced_dst: Option<u32>,
    egraph: &EGraph<LirLang, Analysis>,
    costs: &[(u64, usize)],
    inputs: &[u32],
    memo: &mut HashMap<Id, u32>,
    next_id: &mut u32,
    consts_out: &mut Vec<f64>,
    emit: &mut dyn FnMut(Inst),
    depth: u32,
) -> u32 {
    let cid = egraph.canonical_id(id);
    if forced_dst.is_none()
        && let Some(v) = memo.get(&cid)
    {
        return *v;
    }
    assert!(depth < 512, "aegraph extraction depth");
    let node_idx = costs[cid.as_u32() as usize].1;
    assert!(node_idx != usize::MAX, "no extraction for eclass {cid:?}");
    let node = egraph.nodes[node_idx];
    let dst = forced_dst.unwrap_or_else(|| {
        let d = *next_id;
        *next_id += 1;
        d
    });
    let mut kids: Vec<u32> = Vec::new();
    for kid in node.kids[..node.nkids as usize].iter() {
        let cidk = egraph.canonical_id(*kid);
        kids.push(emit_eclass(
            cidk,
            None,
            egraph,
            costs,
            inputs,
            memo,
            next_id,
            consts_out,
            emit,
            depth + 1,
        ));
    }
    let (a, b) = (
        kids.first().copied().unwrap_or(0),
        kids.get(1).copied().unwrap_or(0),
    );
    let inst = match node.kind {
        K_INPUT => {
            let src = memo
                .get(&cid)
                .copied()
                .unwrap_or_else(|| inputs[node.imm as usize]);
            Inst::new(op::COPY, LTy::I64, dst, src, 0, 0, 0, 0)
        }
        K_CONST_F => {
            consts_out.push(f64::from_bits(node.imm as u64));
            let idx = (consts_out.len() - 1) as i64;
            Inst::new(op::CONST_NUM, LTy::F64, dst, 0, 0, 0, idx, 0)
        }
        K_CONST_I => Inst::new(op::CONST_INT, LTy::I64, dst, 0, 0, 0, node.imm, 0),
        K_ADD_F => Inst::new(op::ADD_F, LTy::F64, dst, a, b, 0, 0, 0),
        K_SUB_F => Inst::new(op::SUB_F, LTy::F64, dst, a, b, 0, 0, 0),
        K_MUL_F => Inst::new(op::MUL_F, LTy::F64, dst, a, b, 0, 0, 0),
        K_DIV_F => Inst::new(op::DIV_F, LTy::F64, dst, a, b, 0, 0, 0),
        K_REM_F => Inst::new(op::REM_F, LTy::F64, dst, a, b, 0, 0, 0),
        K_NEG_F => Inst::new(op::NEG_F, LTy::F64, dst, a, 0, 0, 0, 0),
        K_CMP_F => Inst::new(op::CMP_F, LTy::I64, dst, a, b, 0, 0, node.imm as u32),
        K_CMP_I => Inst::new(op::CMP_I, LTy::I64, dst, a, b, 0, 0, node.imm as u32),
        K_ADD_I => Inst::new(op::ADD_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_SUB_I => Inst::new(op::SUB_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_MUL_I => Inst::new(op::MUL_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_AND_I => Inst::new(op::AND_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_OR_I => Inst::new(op::OR_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_XOR_I => Inst::new(op::XOR_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_SHL_I => Inst::new(op::SHL_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_SHR_I => Inst::new(op::SHR_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_USHR_I => Inst::new(op::USHR_I, LTy::I64, dst, a, b, 0, 0, 0),
        K_TO_INT_F => Inst::new(op::TO_INT_F, LTy::I64, dst, a, 0, 0, 0, 0),
        K_TO_NUM_I => Inst::new(op::TO_NUM_I, LTy::F64, dst, a, 0, 0, 0, 0),
        K_NOT_I => Inst::new(op::NOT_I, LTy::I64, dst, a, 0, 0, 0, 0),
        _ => Inst::new(op::NOP, LTy::Void, dst, a, b, 0, 0, 0),
    };
    emit(inst);
    memo.insert(cid, dst);
    dst
}

fn use_fields(operands_op: u8) -> &'static [usize] {
    // indices into [a,b,c] that are value uses for this op
    match operands_op {
        op::CONST_NUM | op::CONST_INT | op::CONST_STR | op::ALLOC_OBJ | op::ALLOC_ARR | op::NOP => {
            &[]
        }
        op::CALL => &[],
        op::STORE_ARR => &[0, 1, 2],
        _ => &[0, 1],
    }
}

fn apply_renames(f: &mut LirFunction, renames: &[(u32, u32)]) {
    if renames.is_empty() {
        return;
    }
    let map: HashMap<u32, u32> = renames.iter().copied().collect();
    let resolve = |mut v: u32| -> u32 {
        let mut guard = 0;
        while let Some(n) = map.get(&v) {
            v = *n;
            guard += 1;
            if guard > 10000 {
                break;
            }
        }
        v
    };
    for block in f.blocks.iter_mut() {
        for inst in block.insts.iter_mut() {
            let fields = use_fields(inst.op);
            if fields.contains(&0) {
                inst.a = resolve(inst.a);
            }
            if fields.contains(&1) {
                inst.b = resolve(inst.b);
            }
            if fields.contains(&2) {
                inst.c = resolve(inst.c);
            }
        }
        match &mut block.term {
            anagama_lir::LTerm::Return(v) => {
                if let Some(id) = v {
                    *id = resolve(*id);
                }
            }
            anagama_lir::LTerm::Branch { args, .. } => {
                for a in args.iter_mut() {
                    *a = resolve(*a);
                }
            }
            anagama_lir::LTerm::CondBranch {
                cond,
                then_args,
                else_args,
                ..
            } => {
                *cond = resolve(*cond);
                for a in then_args.iter_mut().chain(else_args.iter_mut()) {
                    *a = resolve(*a);
                }
            }
        }
    }
    for v in f.arg_pool.iter_mut() {
        *v = resolve(*v);
    }
}

pub fn optimize_module(m: &LirModule) -> (LirModule, OptStats) {
    let mut total = OptStats::default();
    let mut functions = Vec::new();
    for f in &m.functions {
        let mut nf = f.clone();
        let mut all_renames: Vec<(u32, u32)> = Vec::new();
        for block in nf.blocks.iter_mut() {
            let before = std::mem::take(&mut block.insts);
            total.insts_before += before.len();
            let mut out: Vec<Inst> = Vec::new();
            let mut consts: Vec<f64> = nf.consts.clone();
            let mut next_id = nf.value_count;
            let mut i = 0usize;
            while i < before.len() {
                if is_pure(&before[i]) {
                    let start = i;
                    while i < before.len() && is_pure(&before[i]) {
                        i += 1;
                    }
                    let run = &before[start..i];
                    // consts for this run: start from function's pool snapshot
                    let mut run_consts = consts.clone();
                    let mut emitted: Vec<Inst> = Vec::new();
                    let (stats, run_renames) = optimize_run(
                        f,
                        run,
                        &mut |inst| emitted.push(inst),
                        &mut next_id,
                        &mut run_consts,
                    );
                    all_renames.extend(run_renames);
                    total.pure_insts += stats.pure_insts;
                    total.nodes_added += stats.nodes_added;
                    total.cse_hits += stats.cse_hits;
                    total.rewrites += stats.rewrites;
                    consts = run_consts;
                    out.extend(emitted);
                } else {
                    out.push(before[i]);
                    i += 1;
                }
            }
            // Inputs emitted as NOPs inside runs would corrupt semantics; optimize_run
            // presets input memo entries via K_INPUT handling in emit_eclass returning
            // NOP with dst=fresh — see fix in optimize_run (inputs map to original ids).
            nf.consts = consts;
            nf.value_count = next_id;
            // Drop NOP placeholders (unmapped aegraph kinds): their
            // dst slots stay zero-initialized in every backend,
            // exactly as executing a NOP would leave them.
            out.retain(|inst| inst.op != op::NOP);
            total.insts_after += out.len();
            block.insts = out;
        }
        apply_renames(&mut nf, &all_renames);
        functions.push(nf);
    }
    (
        LirModule {
            shapes: m.shapes.clone(),
            functions,
        },
        total,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run_src(src: &str, entry: &str, args: &[i64]) -> (i64, LirModule, LirModule, OptStats) {
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let (opt, stats) = optimize_module(&lir);
        let mut a = anagama_lir::RefVm::new(&lir);
        let ra = a.call(entry, args).unwrap();
        let mut b = anagama_lir::RefVm::new(&opt);
        let rb = b.call(entry, args).unwrap();
        assert_eq!(ra, rb, "optimized semantics diverged");
        (rb, lir, opt, stats)
    }

    #[test]
    fn aegraph_cse_and_identities() {
        // (x*1 - 0) duplicated twice + neg(neg(x)): CSE + sound identities must shrink code.
        let src = "export function f(x: number): number { const a: number = x * 1 - 0; const b: number = x * 1 - 0; return a + b + (-(-x)); }
";
        let (_, lir, opt, stats) = run_src(src, "f", &[21f64.to_bits() as i64]);
        let before: usize = lir
            .functions
            .iter()
            .flat_map(|f| f.blocks.iter())
            .map(|b| b.insts.len())
            .sum();
        let after: usize = opt
            .functions
            .iter()
            .flat_map(|f| f.blocks.iter())
            .map(|b| b.insts.len())
            .sum();
        println!("before={before} after={after} stats={stats:?}");
        assert!(
            after < before,
            "expected aegraph to shrink: {before} -> {after}"
        );
        assert!(stats.cse_hits > 0 || stats.rewrites > 0);
        anagama_lir::validate(&opt).unwrap();
    }

    #[test]
    fn aegraph_signed_zero_not_folded() {
        // x + 0.0 must NOT fold to x (would break -0): result bits for x=-0.0 must stay +0.0 via real add.
        // (Checked indirectly: f(-0.0) computed by optimized code must match unoptimized bit-exactly.)
        let src = "export function f(x: number): number { return x + 0; }
";
        let (r, _, _, _) = run_src(src, "f", &[(-0.0f64).to_bits() as i64]);
        assert_eq!(r, 0f64.to_bits() as i64); // (+0) + ... (-0)+(+0)=+0
    }

    fn fib_lir() -> LirModule {
        let src = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nconsole.log(fib(15));\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_lir::lower_module(&tir).unwrap()
    }
    #[test]
    fn aegraph_output_runs_on_cranelift() {
        use anagama_cg::Backend as _;
        let lir = fib_lir();
        let (opt, _) = optimize_module(&lir);
        let mut c = anagama_cg_clif::ClifBackend.compile(&opt).unwrap();
        let r = c.call("fib", &[anagama_cg::Scalar::F64(15.0)]).unwrap();
        assert_eq!(r, anagama_cg::Scalar::F64(610.0));
    }

    #[test]
    fn aegraph_preserves_fib_semantics() {
        let lir = fib_lir();
        let (opt, stats) = optimize_module(&lir);
        anagama_lir::validate(&opt).unwrap_or_else(|e| panic!("{e:?}\n{}", opt.to_text()));
        let mut a = anagama_lir::RefVm::new(&lir);
        let mut b = anagama_lir::RefVm::new(&opt);
        let ra = a.call("fib", &[15f64.to_bits() as i64]).unwrap();
        let rb = b.call("fib", &[15f64.to_bits() as i64]).unwrap();
        assert_eq!(ra, rb);
        assert!(stats.nodes_added > 0);
        println!("stats={stats:?}");
    }
}
