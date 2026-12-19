//! `anagama-seal`: ladder placement (S/G/D per ADR-49/26) + guard synthesis spec.

use anagama_syntax::{Expr, Stmt, StmtKind, SyntaxModule, TyExpr};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rung {
    Sealed,
    Guarded,
    Dynamic,
}

impl Rung {
    pub fn label(&self) -> &'static str {
        match self {
            Rung::Sealed => "S",
            Rung::Guarded => "G",
            Rung::Dynamic => "D",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuardSpec {
    pub function: String,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub function: String,
    pub rung: Rung,
    pub reasons: Vec<String>,
    pub guards: Vec<GuardSpec>,
}

fn expr_has_json_parse(e: &Expr, guards: &mut Vec<String>) -> Option<TyExpr> {
    match e {
        Expr::TypeCast(inner, ty) => {
            if is_json_parse(inner) {
                guards.push(format!("json-schema-cast: {ty}"));
                return Some(ty.clone());
            }
            expr_has_json_parse(inner, guards)
        }
        Expr::Call(callee, args) => {
            if matches!(&**callee, Expr::Ident(n) if n == "decodeInto") {
                guards.push("json-schema-into: decodeInto".into());
            }
            expr_has_json_parse(callee, guards);
            let mut found = None;
            for a in args {
                found = expr_has_json_parse(a, guards).or(found);
            }
            found
        }
        Expr::BinOp(_, a, b) | Expr::Index(a, b) => {
            expr_has_json_parse(a, guards);
            expr_has_json_parse(b, guards)
        }
        // Batch PAH: JSON casts hide inside template substitutions.
        Expr::TemplateString(inner) => expr_has_json_parse(inner, guards),
        _ => None,
    }
}

pub fn is_json_parse(e: &Expr) -> bool {
    matches!(e, Expr::Call(callee, _) if matches!(&**callee, Expr::Member(obj, m) if m == "parse" && matches!(&**obj, Expr::Ident(n) if n == "JSON")))
}

fn scan_stmt(s: &Stmt, guards: &mut Vec<String>, casts: &mut Vec<String>) {
    match &s.kind {
        StmtKind::VarDecl { init, .. } => {
            let _ = expr_has_json_parse(init, guards);
            collect_casts(init, casts);
        }
        StmtKind::Assign { value, .. } => {
            let _ = expr_has_json_parse(value, guards);
            collect_casts(value, casts);
        }
        StmtKind::ExprStmt(e) | StmtKind::Return(Some(e)) => {
            let _ = expr_has_json_parse(e, guards);
            collect_casts(e, casts);
        }
        StmtKind::If { cond, then, els } => {
            collect_casts(cond, casts);
            for x in then.iter().chain(els) {
                scan_stmt(x, guards, casts);
            }
        }
        StmtKind::While { cond, body } => {
            collect_casts(cond, casts);
            for x in body {
                scan_stmt(x, guards, casts);
            }
        }
        StmtKind::For {
            init,
            cond,
            update,
            body,
        } => {
            collect_casts(cond, casts);
            scan_stmt(init, guards, casts);
            scan_stmt(update, guards, casts);
            for x in body {
                scan_stmt(x, guards, casts);
            }
        }
        StmtKind::Block(ss) => {
            for x in ss {
                scan_stmt(x, guards, casts);
            }
        }
        _ => {}
    }
}

fn collect_casts(e: &Expr, casts: &mut Vec<String>) {
    match e {
        Expr::TypeCast(inner, ty) => {
            casts.push(format!("as {ty}"));
            collect_casts(inner, casts);
        }
        Expr::Call(c, args) => {
            collect_casts(c, casts);
            for a in args {
                collect_casts(a, casts);
            }
        }
        Expr::BinOp(_, a, b) | Expr::Index(a, b) => {
            collect_casts(a, casts);
            collect_casts(b, casts);
        }
        Expr::Member(o, _) => collect_casts(o, casts),
        Expr::TemplateString(inner) => collect_casts(inner, casts),
        Expr::Ternary(a, b, c) => {
            collect_casts(a, casts);
            collect_casts(b, casts);
            collect_casts(c, casts);
        }
        Expr::Logical { left, right, .. } => {
            collect_casts(left, casts);
            collect_casts(right, casts);
        }
        _ => {}
    }
}

pub fn classify(module: &SyntaxModule) -> Vec<Placement> {
    let mut out = Vec::new();
    for f in &module.functions {
        let mut reasons = Vec::new();
        let mut guards: Vec<GuardSpec> = Vec::new();
        let implicit_params: Vec<&str> = f
            .params
            .iter()
            .filter(|(_, t)| t.is_none())
            .map(|(n, _)| n.as_str())
            .collect();
        if !implicit_params.is_empty() {
            reasons.push(format!(
                "implicit param types: {}",
                implicit_params.join(",")
            ));
        }
        if f.ret.is_none() {
            reasons.push("implicit return type".into());
        }
        let any_param = f.params.iter().any(|(_, t)| matches!(t, Some(TyExpr::Any)));
        if any_param {
            reasons.push("any-typed parameter at boundary".into());
        }
        let mut raw_guards: Vec<String> = Vec::new();
        let mut casts: Vec<String> = Vec::new();
        for s in &f.body {
            scan_stmt(s, &mut raw_guards, &mut casts);
        }
        for (i, g) in raw_guards.iter().enumerate() {
            guards.push(GuardSpec {
                function: f.name.clone(),
                kind: "json-schema".into(),
                detail: format!("{g}#{i}"),
            });
        }
        for c in &casts {
            if !c.contains("JSON") {
                guards.push(GuardSpec {
                    function: f.name.clone(),
                    kind: "as-cast".into(),
                    detail: c.clone(),
                });
            }
        }
        if any_param {
            guards.push(GuardSpec {
                function: f.name.clone(),
                kind: "any-param".into(),
                detail: "runtime type guard synthesized".into(),
            });
        }
        let rung = if !implicit_params.is_empty() || f.ret.is_none() {
            Rung::Dynamic
        } else if !guards.is_empty() {
            Rung::Guarded
        } else {
            Rung::Sealed
        };
        if rung == Rung::Sealed {
            reasons.push("explicit types, sealable constructs, no trust-boundary casts".into());
        }
        out.push(Placement {
            function: f.name.clone(),
            rung,
            reasons,
            guards,
        });
    }
    if !module.toplevel.is_empty() {
        out.push(Placement {
            function: "main".into(),
            rung: Rung::Guarded,
            reasons: vec!["top-level entry; console/JSON host boundaries guarded".into()],
            guards: module
                .toplevel
                .iter()
                .flat_map(|s| {
                    let mut g = Vec::new();
                    let mut c = Vec::new();
                    scan_stmt(s, &mut g, &mut c);
                    g.into_iter()
                        .map(move |d| GuardSpec {
                            function: "main".into(),
                            kind: "json-schema".into(),
                            detail: d,
                        })
                        .collect::<Vec<_>>()
                })
                .collect(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sealed_and_guarded() {
        let src = "export function fib(n: number): number { return n; }\nexport function dec(s: string): number { const o = JSON.parse(s) as {a: number}; return o.a; }\n";
        let m = anagama_syntax::parse_source(src).module;
        let p = classify(&m);
        assert_eq!(p[0].rung, Rung::Sealed);
        assert_eq!(p[1].rung, Rung::Guarded);
        assert!(!p[1].guards.is_empty());
    }
}
