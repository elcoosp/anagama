//! D0 coverage and lightweight profiler counters.
//!
//! Instrumentation is opt-in: `DynVm` carries `None` by default, so the
//! ordinary interpreter loop pays one branch per instruction and allocates
//! nothing. `RunStats` holds the executed bytecode entries per function
//! (function/statement coverage) plus total steps, function call counts and
//! per-opcode counts (profile). D0 bytecode has no source line table, so
//! statement coverage is reported over bytecode offsets within each
//! function.

use crate::ByteInst;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default)]
pub struct FnCoverage {
    pub calls: u64,
    pub code_len: usize,
    pub executed: BTreeSet<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct D0Coverage {
    pub functions: BTreeMap<String, FnCoverage>,
}

impl D0Coverage {
    pub fn record_entry(&mut self, name: &str, code_len: usize) {
        let entry = self.functions.entry(name.to_string()).or_default();
        entry.calls += 1;
        entry.code_len = code_len;
    }

    pub fn record_inst(&mut self, name: &str, pc: usize) {
        if let Some(entry) = self.functions.get_mut(name) {
            entry.executed.insert(pc);
        }
    }

    /// Render a text report. `defined` supplies every function compiled in
    /// the module (including never-entered ones); any runtime-compiled
    /// function seen in the coverage table is included too.
    pub fn render(&self, defined: &[(String, usize)]) -> String {
        let mut rows: Vec<(String, usize, &FnCoverage)> = Vec::new();
        let empty = FnCoverage::default();
        for (name, code_len) in defined {
            let entry = self.functions.get(name).unwrap_or(&empty);
            rows.push((name.clone(), *code_len, entry));
        }
        for (name, entry) in &self.functions {
            if !defined.iter().any(|(n, _)| n == name) {
                rows.push((name.clone(), entry.code_len, entry));
            }
        }
        let total_fns = rows.len();
        let covered_fns = rows.iter().filter(|(_, _, e)| e.calls > 0).count();
        let total_insts: usize = rows.iter().map(|(_, len, _)| *len).sum();
        let covered_insts: usize = rows
            .iter()
            .map(|(_, len, e)| e.executed.range(0..*len).count())
            .sum();
        let mut out = String::new();
        out.push_str("# D0 coverage (function/bytecode-statement; D0 has no source line table)\n");
        out.push_str(&format!(
            "functions: {covered_fns}/{total_fns} ({})\n",
            pct(covered_fns, total_fns)
        ));
        out.push_str(&format!(
            "statements: {covered_insts}/{total_insts} ({})\n",
            pct(covered_insts, total_insts)
        ));
        for (name, len, entry) in rows {
            let hit = entry.executed.range(0..len).count();
            let mut line = format!(
                "  fn {name}: calls={} statements={hit}/{len} ({})",
                entry.calls,
                pct(hit, len)
            );
            if hit < len && len > 0 {
                let missing: Vec<String> = (0..len)
                    .filter(|pc| !entry.executed.contains(pc))
                    .take(16)
                    .map(|pc| pc.to_string())
                    .collect();
                let more = len - hit > missing.len();
                line.push_str(&format!(
                    " uncovered=[{}{}]",
                    missing.join(","),
                    if more { ",..." } else { "" }
                ));
            }
            out.push_str(&line);
            out.push('\n');
        }
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct D0Profile {
    pub steps: u64,
    pub function_calls: BTreeMap<String, u64>,
    pub op_counts: BTreeMap<&'static str, u64>,
}

impl D0Profile {
    pub fn record_entry(&mut self, name: &str) {
        *self.function_calls.entry(name.to_string()).or_default() += 1;
    }

    pub fn record_step(&mut self, inst: &ByteInst) {
        self.steps += 1;
        *self.op_counts.entry(op_name(inst)).or_default() += 1;
    }

    pub fn render(&self) -> String {
        let calls: u64 = self.function_calls.values().sum();
        let mut out = format!("D0 profile: steps={} function_calls={calls}\n", self.steps);
        let mut ops: Vec<(&str, u64)> = self.op_counts.iter().map(|(k, v)| (*k, *v)).collect();
        ops.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let shown = ops
            .iter()
            .take(16)
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" ");
        let rest = if ops.len() > 16 {
            format!(" (+{} more ops)", ops.len() - 16)
        } else {
            String::new()
        };
        out.push_str(&format!("ops: {shown}{rest}\n"));
        let mut fns: Vec<(&str, u64)> = self
            .function_calls
            .iter()
            .map(|(k, v)| (k.as_str(), *v))
            .collect();
        fns.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let shown_fns = fns
            .iter()
            .take(16)
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" ");
        let rest_fns = if fns.len() > 16 {
            format!(" (+{} more fns)", fns.len() - 16)
        } else {
            String::new()
        };
        out.push_str(&format!("functions: {shown_fns}{rest_fns}\n"));
        out
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunStats {
    pub coverage: Option<D0Coverage>,
    pub profile: Option<D0Profile>,
}

impl RunStats {
    pub fn record_entry(&mut self, name: &str, code_len: usize) {
        if let Some(cov) = &mut self.coverage {
            cov.record_entry(name, code_len);
        }
        if let Some(prof) = &mut self.profile {
            prof.record_entry(name);
        }
    }

    pub fn record_step(&mut self, name: &str, pc: usize, inst: &ByteInst) {
        if let Some(cov) = &mut self.coverage {
            cov.record_inst(name, pc);
        }
        if let Some(prof) = &mut self.profile {
            prof.record_step(inst);
        }
    }
}

fn pct(hit: usize, total: usize) -> String {
    if total == 0 {
        "100.0%".to_string()
    } else {
        format!("{:.1}%", (hit as f64) * 100.0 / (total as f64))
    }
}

pub fn op_name(inst: &ByteInst) -> &'static str {
    match inst {
        ByteInst::SetLoc(_) => "SetLoc",
        ByteInst::ConstNum(_) => "ConstNum",
        ByteInst::ConstBigInt(_) => "ConstBigInt",
        ByteInst::ConstBool(_) => "ConstBool",
        ByteInst::ConstStr(_) => "ConstStr",
        ByteInst::ConstVoid => "ConstVoid",
        ByteInst::ConstHole => "ConstHole",
        ByteInst::ConstNull => "ConstNull",
        ByteInst::ConstTdz => "ConstTdz",
        ByteInst::LoadLocal(_) => "LoadLocal",
        ByteInst::StoreLocal(_) => "StoreLocal",
        ByteInst::StoreLocalDecl(_) => "StoreLocalDecl",
        ByteInst::Dup => "Dup",
        ByteInst::Dup2 => "Dup2",
        ByteInst::Pop => "Pop",
        ByteInst::BinOp(_) => "BinOp",
        ByteInst::Neg => "Neg",
        ByteInst::Not => "Not",
        ByteInst::BitNot => "BitNot",
        ByteInst::AddDelta(_) => "AddDelta",
        ByteInst::Jump(_) => "Jump",
        ByteInst::JumpIfFalse(_) => "JumpIfFalse",
        ByteInst::JumpIfNullish(_) => "JumpIfNullish",
        ByteInst::JumpIfUndefined(_) => "JumpIfUndefined",
        ByteInst::JumpFinally { .. } => "JumpFinally",
        ByteInst::Call { .. } => "Call",
        ByteInst::CallSpread { .. } => "CallSpread",
        ByteInst::MakeClosureMemo { .. } => "MakeClosureMemo",
        ByteInst::MakeClosure { .. } => "MakeClosure",
        ByteInst::CallValue { .. } => "CallValue",
        ByteInst::CallValueSpread { .. } => "CallValueSpread",
        ByteInst::NewCallValue { .. } => "NewCallValue",
        ByteInst::CallValueThis { .. } => "CallValueThis",
        ByteInst::CallValueThisSpread { .. } => "CallValueThisSpread",
        ByteInst::PrintSpread { .. } => "PrintSpread",
        ByteInst::TdzThrow => "TdzThrow",
        ByteInst::Intrinsic(_) => "Intrinsic",
        ByteInst::IntrinsicSpread { .. } => "IntrinsicSpread",
        ByteInst::NumPred(_) => "NumPred",
        ByteInst::ArrayIsArray => "ArrayIsArray",
        ByteInst::ParseNum { .. } => "ParseNum",
        ByteInst::HostIo(_) => "HostIo",
        ByteInst::HostIoSpread { .. } => "HostIoSpread",
        ByteInst::ArrCall { .. } => "ArrCall",
        ByteInst::ArrCallSpread { .. } => "ArrCallSpread",
        ByteInst::StrCall { .. } => "StrCall",
        ByteInst::StrCallSpread { .. } => "StrCallSpread",
        ByteInst::Print { .. } => "Print",
        ByteInst::ToString => "ToString",
        ByteInst::ToStringHint => "ToStringHint",
        ByteInst::ToNumber => "ToNumber",
        ByteInst::IntToStr => "IntToStr",
        ByteInst::Typeof => "Typeof",
        ByteInst::Return => "Return",
        ByteInst::Throw => "Throw",
        ByteInst::Await => "Await",
        ByteInst::Yield => "Yield",
        ByteInst::YieldDelegate => "YieldDelegate",
        ByteInst::ArrayNew { .. } => "ArrayNew",
        ByteInst::ArrayGet => "ArrayGet",
        ByteInst::ArraySet => "ArraySet",
        ByteInst::ArraySetDup => "ArraySetDup",
        ByteInst::ArraySetKeep => "ArraySetKeep",
        ByteInst::ArrayLen => "ArrayLen",
        ByteInst::ObjectNew { .. } => "ObjectNew",
        ByteInst::ObjectKeys { .. } => "ObjectKeys",
        ByteInst::ObjectIs => "ObjectIs",
        ByteInst::FieldGet { .. } => "FieldGet",
        ByteInst::FieldSet { .. } => "FieldSet",
        ByteInst::FieldSetDup { .. } => "FieldSetDup",
        ByteInst::FieldSetKeep { .. } => "FieldSetKeep",
        ByteInst::DeleteField { .. } => "DeleteField",
        ByteInst::DeleteIndex => "DeleteIndex",
        ByteInst::GlobalGet { .. } => "GlobalGet",
        ByteInst::GlobalSet { .. } => "GlobalSet",
        ByteInst::GlobalTypeof { .. } => "GlobalTypeof",
        ByteInst::LoadGlobal { .. } => "LoadGlobal",
        ByteInst::StoreGlobal { .. } => "StoreGlobal",
        ByteInst::LoadGlobalCapture { .. } => "LoadGlobalCapture",
        ByteInst::LoadCell { .. } => "LoadCell",
        ByteInst::BindCapture { .. } => "BindCapture",
        ByteInst::ReboxLocal { .. } => "ReboxLocal",
        ByteInst::ReboxLocalKeep { .. } => "ReboxLocalKeep",
        ByteInst::LoadExports => "LoadExports",
        ByteInst::StoreExports => "StoreExports",
        ByteInst::StoreExportsAlias => "StoreExportsAlias",
        ByteInst::LoadModuleExports => "LoadModuleExports",
        ByteInst::LoadNewTarget => "LoadNewTarget",
        ByteInst::Require => "Require",
        ByteInst::ImportMeta => "ImportMeta",
        ByteInst::ImportNamespace => "ImportNamespace",
        ByteInst::DynamicImport => "DynamicImport",
        ByteInst::ExportFrom => "ExportFrom",
        ByteInst::ExportStar => "ExportStar",
        ByteInst::ExportNs => "ExportNs",
        ByteInst::Eval => "Eval",
        ByteInst::FunctionCtor { .. } => "FunctionCtor",
        ByteInst::JsonParse { .. } => "JsonParse",
        ByteInst::JsonParseShape { .. } => "JsonParseShape",
        ByteInst::JsonStringify { .. } => "JsonStringify",
        ByteInst::MakeRegExp { .. } => "MakeRegExp",
        ByteInst::MemberLength => "MemberLength",
        ByteInst::CollLen => "CollLen",
        ByteInst::ForInKey => "ForInKey",
        ByteInst::ForInKeys => "ForInKeys",
        ByteInst::BuiltinMethod { .. } => "BuiltinMethod",
        ByteInst::BuiltinObject => "BuiltinObject",
        ByteInst::LoadBuiltin { .. } => "LoadBuiltin",
        ByteInst::SetupTry { .. } => "SetupTry",
        ByteInst::EndTry => "EndTry",
        ByteInst::EnterFinally => "EnterFinally",
        ByteInst::EndFinally { .. } => "EndFinally",
        ByteInst::SetupFinally { .. } => "SetupFinally",
        ByteInst::TemplateObject { .. } => "TemplateObject",
        ByteInst::Swap => "Swap",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_reports_functions_and_uncovered_offsets() {
        let mut cov = D0Coverage::default();
        cov.record_entry("f", 3);
        cov.record_inst("f", 0);
        cov.record_inst("f", 2);
        let defined = vec![("f".to_string(), 3), ("g".to_string(), 4)];
        let report = cov.render(&defined);
        assert!(report.contains("functions: 1/2 (50.0%)"));
        assert!(report.contains("statements: 2/7 (28.6%)"));
        assert!(report.contains("fn f: calls=1 statements=2/3 (66.7%) uncovered=[1]"));
        assert!(report.contains("fn g: calls=0 statements=0/4 (0.0%) uncovered=[0,1,2,3]"));
    }

    #[test]
    fn profile_counts_steps_and_ops() {
        let mut prof = D0Profile::default();
        prof.record_entry("f");
        prof.record_entry("f");
        prof.record_step(&ByteInst::ConstNum(1.0));
        prof.record_step(&ByteInst::Call { func: 0, argc: 0 });
        let report = prof.render();
        assert!(report.starts_with("D0 profile: steps=2 function_calls=2\n"));
        assert!(report.contains("ConstNum=1"));
        assert!(report.contains("Call=1"));
        assert!(report.contains("functions: f=2"));
    }
}
