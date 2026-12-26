//! Plain-JS emit from the anagama-syntax AST (ADR-48 seed): type erasure for the
//! sealed subset. Guarded boundaries (`as` casts, incl. JSON schema casts)
//! are REFUSED by the caller — dropping them would change semantics.

use anagama_syntax::{BinOpKind, Expr, Stmt, StmtKind, SyntaxModule};

fn num(n: f64) -> String {
    if n == n.trunc() && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn op_str(op: BinOpKind) -> &'static str {
    match op {
        BinOpKind::Add => "+",
        BinOpKind::Sub => "-",
        BinOpKind::Mul => "*",
        BinOpKind::Div => "/",
        BinOpKind::Rem => "%",
        BinOpKind::BitOr => "|",
        BinOpKind::BitAnd => "&",
        BinOpKind::BitXor => "^",
        BinOpKind::Shl => "<<",
        BinOpKind::Shr => ">>",
        BinOpKind::UShr => ">>>",
        BinOpKind::Pow => "**",
        BinOpKind::Eq => "===",
        BinOpKind::Ne => "!==",
        BinOpKind::Lt => "<",
        BinOpKind::Le => "<=",
        BinOpKind::Gt => ">",
        BinOpKind::Ge => ">=",
        BinOpKind::Instanceof => "instanceof",
        BinOpKind::LooseEq => "==",
        BinOpKind::LooseNe => "!=",
        BinOpKind::In => "in",
    }
}

pub fn emit_expr(e: &Expr) -> String {
    match e {
        Expr::Num(n) => num(*n),
        Expr::BigInt(s) => format!("{s}n"),
        Expr::UnaryBitNot(x) => format!("(~{})", emit_expr(x)),
        Expr::Str(s) => format!("{s:?}"),
        Expr::Bool(b) => b.to_string(),
        Expr::Ident(n) => n.clone(),
        Expr::BinOp(op, a, b) => format!("({} {} {})", emit_expr(a), op_str(*op), emit_expr(b)),
        Expr::Await(e) => format!("await {}", emit_expr(e)),
        // Batch PAH: template substitution round-trips as `${e}`.
        Expr::TemplateString(e) => format!("`${{{}}}`", emit_expr(e)),
        // Batch PAF: elision emits empty (hole in the literal).
        Expr::Hole => String::new(),
        Expr::RegExp { pattern, flags } => format!("/{pattern}/{flags}"),
        Expr::Sequence(es) => format!(
            "({})",
            es.iter().map(emit_expr).collect::<Vec<_>>().join(", ")
        ),
        Expr::UnaryNeg(x) => format!("(-{})", emit_expr(x)),
        Expr::UnaryPlus(x) => format!("(+{})", emit_expr(x)),
        Expr::UnaryNot(x) => format!("(!{})", emit_expr(x)),
        Expr::WithRef { fallback, .. } => emit_expr(fallback),
        Expr::WithUpdate {
            target,
            delta,
            prefix,
        } => {
            let op = if *delta >= 0.0 { "++" } else { "--" };
            if *prefix {
                format!("{op}{}", emit_expr(target))
            } else {
                format!("{}{op}", emit_expr(target))
            }
        }
        Expr::IncDec {
            name,
            delta,
            prefix,
        } => {
            let op = if *delta >= 0.0 { "++" } else { "--" };
            if *prefix {
                format!("{op}{name}")
            } else {
                format!("{name}{op}")
            }
        }
        Expr::Spread(inner) => format!("...{}", emit_expr(inner)),
        Expr::Delete(inner) => format!("delete {}", emit_expr(inner)),
        Expr::Typeof(inner) => format!("typeof {}", emit_expr(inner)),
        Expr::LogicalAssign { target, op, value } => {
            let sym = match op {
                anagama_syntax::LogAssignOp::And => "&&=",
                anagama_syntax::LogAssignOp::Or => "||=",
                anagama_syntax::LogAssignOp::Nullish => "??=",
            };
            format!("{} {sym} {}", emit_expr(target), emit_expr(value))
        }
        Expr::AssignVal(target, value) => {
            format!("{} = {}", emit_expr(target), emit_expr(value))
        }
        Expr::IncDecMember {
            obj,
            key,
            delta,
            prefix,
        } => {
            let base = match key {
                anagama_syntax::MemberKey::Field(f) => format!("{}.{f}", emit_expr(obj)),
                anagama_syntax::MemberKey::Index(i) => {
                    format!("{}[{}]", emit_expr(obj), emit_expr(i))
                }
            };
            let op = if *delta >= 0.0 { "++" } else { "--" };
            if *prefix {
                format!("{op}{base}")
            } else {
                format!("{base}{op}")
            }
        }
        Expr::New(c, args) => {
            let args: Vec<String> = args.iter().map(emit_expr).collect();
            format!("new {}({})", emit_expr(c), args.join(", "))
        }
        Expr::Call(c, args) => {
            let args: Vec<String> = args.iter().map(emit_expr).collect();
            format!("{}({})", emit_expr(c), args.join(", "))
        }
        Expr::Member(o, m) => format!("{}.{m}", emit_expr(o)),
        Expr::Index(o, i) => format!("{}[{}]", emit_expr(o), emit_expr(i)),
        Expr::ObjectLit(fields) => {
            let fs: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{k}: {}", emit_expr(v)))
                .collect();
            format!("{{{}}}", fs.join(", "))
        }
        Expr::ArrayLit(es) => {
            let xs: Vec<String> = es.iter().map(emit_expr).collect();
            format!("[{}]", xs.join(", "))
        }
        Expr::TypeCast(inner, _) => emit_expr(inner),
        Expr::Ternary(c, a, b) => {
            format!("({} ? {} : {})", emit_expr(c), emit_expr(a), emit_expr(b))
        }
        Expr::Logical { and, left, right } => format!(
            "({} {} {})",
            emit_expr(left),
            if *and { "&&" } else { "||" },
            emit_expr(right)
        ),
        Expr::Nullish { left, right } => {
            format!("({} ?? {})", emit_expr(left), emit_expr(right))
        }
        Expr::OptionalChain { base, steps } => {
            let mut s = emit_expr(base);
            for st in steps {
                match st {
                    anagama_syntax::ChainStep::Field { name, optional, .. } => {
                        s.push_str(if *optional { "?." } else { "." });
                        s.push_str(name);
                    }
                    anagama_syntax::ChainStep::Index {
                        index, optional, ..
                    } => {
                        s.push_str(if *optional { "?.[" } else { "[" });
                        s.push_str(&emit_expr(index));
                        s.push(']');
                    }
                    anagama_syntax::ChainStep::Call { args, optional, .. } => {
                        s.push_str(if *optional { "?.(" } else { "(" });
                        let xs: Vec<String> = args.iter().map(emit_expr).collect();
                        s.push_str(&xs.join(", "));
                        s.push(')');
                    }
                }
            }
            s
        }
        Expr::FnExpr {
            params,
            body,
            rest,
            defaults,
            ..
        } => {
            let mut inner = String::new();
            emit_stmts(body, 1, &mut inner);
            format!(
                "({}) => {{\n{inner}  }}",
                param_list(params, *rest, defaults)
            )
        }
        Expr::GeneratorFnExpr(inner) => match &**inner {
            Expr::FnExpr {
                params,
                body,
                rest,
                defaults,
                ..
            } => {
                let mut inner = String::new();
                emit_stmts(body, 1, &mut inner);
                format!(
                    "(function* ({}) {{\n{inner}  }})",
                    param_list(params, *rest, defaults)
                )
            }
            other => emit_expr(other),
        },
        Expr::AsyncFnExpr(inner) => match &**inner {
            Expr::FnExpr {
                params,
                body,
                rest,
                defaults,
                arrow,
                ..
            } => {
                let mut inner = String::new();
                emit_stmts(body, 1, &mut inner);
                if *arrow {
                    format!(
                        "async ({}) => {{\n{inner}  }}",
                        param_list(params, *rest, defaults)
                    )
                } else {
                    format!(
                        "async function ({}) {{\n{inner}  }}",
                        param_list(params, *rest, defaults)
                    )
                }
            }
            other => emit_expr(other),
        },
        Expr::Yield { argument, delegate } => match argument {
            Some(a) => {
                let star = if *delegate { "* " } else { " " };
                format!("yield{star}{}", emit_expr(a))
            }
            None => "yield".to_string(),
        },
    }
}

fn param_list(params: &[String], rest: Option<usize>, defaults: &[Option<Expr>]) -> String {
    let parts: Vec<String> = params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if rest == Some(i) {
                format!("...{p}")
            } else if let Some(Some(d)) = defaults.get(i) {
                format!("{} = {}", p, emit_expr(d))
            } else {
                p.clone()
            }
        })
        .collect();
    parts.join(", ")
}

pub fn emit_stmts(stmts: &[Stmt], indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    for s in stmts {
        match &s.kind {
            StmtKind::With { obj, body, .. } => {
                out.push_str(&format!("{pad}with ({}) {{\n", emit_expr(obj)));
                emit_stmts(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::VarDecl { name, init, .. } => {
                out.push_str(&format!("{pad}let {name} = {};\n", emit_expr(init)))
            }
            StmtKind::Assign { target, value } => out.push_str(&format!(
                "{pad}{} = {};\n",
                emit_expr(target),
                emit_expr(value)
            )),
            StmtKind::SharedInit { name, value } => {
                out.push_str(&format!("{pad}{name} = {};\n", emit_expr(value)))
            }
            StmtKind::ExprStmt(e) => {
                // Batch FW: skip converter-synthesized
                // module.exports assignments (D0 surface only).
                let is_exports = matches!(e, Expr::AssignVal(t, _)
                    if matches!(&**t, Expr::Member(o, _)
                        if matches!(&**o, Expr::Ident(m) if m == "module")
                            || matches!(&**o, Expr::Member(o2, f2)
                                if f2 == "exports"
                                    && matches!(&**o2, Expr::Ident(m) if m == "module"))));
                if !is_exports {
                    out.push_str(&format!("{pad}{};\n", emit_expr(e)));
                }
            }
            StmtKind::Return(v) => match v {
                Some(e) => out.push_str(&format!("{pad}return {};\n", emit_expr(e))),
                None => out.push_str(&format!("{pad}return;\n")),
            },
            StmtKind::If { cond, then, els } => {
                out.push_str(&format!("{pad}if ({}) {{\n", emit_expr(cond)));
                emit_stmts(then, indent + 1, out);
                if els.is_empty() {
                    out.push_str(&format!("{pad}}}\n"));
                } else {
                    out.push_str(&format!("{pad}}} else {{\n"));
                    emit_stmts(els, indent + 1, out);
                    out.push_str(&format!("{pad}}}\n"));
                }
            }
            StmtKind::While { cond, body } => {
                out.push_str(&format!("{pad}while ({}) {{\n", emit_expr(cond)));
                emit_stmts(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                let init_s = match &init.kind {
                    StmtKind::VarDecl { name, init: e, .. } => {
                        format!("let {name} = {}", emit_expr(e))
                    }
                    StmtKind::ExprStmt(e) => emit_expr(e),
                    _ => String::new(),
                };
                let upd_s = match &update.kind {
                    StmtKind::ExprStmt(e) => emit_expr(e),
                    _ => String::new(),
                };
                out.push_str(&format!(
                    "{pad}for ({init_s}; {}; {upd_s}) {{\n",
                    emit_expr(cond)
                ));
                emit_stmts(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::ForIn {
                name, coll, body, ..
            } => {
                out.push_str(&format!(
                    "{pad}for (const {name} in {}) {{\n",
                    emit_expr(coll)
                ));
                emit_stmts(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::FnDecl {
                name,
                params,
                body,
                rest,
                defaults,
                generator,
                ..
            } => {
                let star = if *generator { "*" } else { "" };
                out.push_str(&format!(
                    "{pad}function{star} {name}({}) {{\n",
                    param_list(params, *rest, defaults)
                ));
                emit_stmts(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::Labeled { label, body } => {
                out.push_str(&format!("{pad}{label}: "));
                emit_stmts(std::slice::from_ref(body.as_ref()), indent, out);
            }
            StmtKind::LabeledBreak(l) => out.push_str(&format!("{pad}break {l};\n")),
            StmtKind::LabeledContinue(l) => out.push_str(&format!("{pad}continue {l};\n")),
            StmtKind::Block(ss) => {
                out.push_str(&format!("{pad}{{\n"));
                emit_stmts(ss, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::Throw(e) => out.push_str(&format!("{pad}throw {};\n", emit_expr(e))),
            StmtKind::TryCatch {
                body,
                param,
                catch_body,
            } => {
                out.push_str(&format!("{pad}try {{\n"));
                emit_stmts(body, indent + 1, out);
                match param {
                    Some(pn) => out.push_str(&format!("{pad}}} catch ({pn}) {{\n")),
                    None => out.push_str(&format!("{pad}}} catch {{\n")),
                }
                emit_stmts(catch_body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::TryFinally { body, finalizer } => {
                out.push_str(&format!("{pad}try {{\n"));
                emit_stmts(body, indent + 1, out);
                out.push_str(&format!("{pad}}} finally {{\n"));
                emit_stmts(finalizer, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            StmtKind::Break => out.push_str(&format!("{pad}break;\n")),
            StmtKind::Continue => out.push_str(&format!("{pad}continue;\n")),
        }
    }
}

/// Whether the module contains any `as` cast (adapter refuses these: dropping
/// a cast would silently drop its runtime guard).
pub fn contains_type_cast(m: &SyntaxModule) -> bool {
    fn expr(e: &Expr) -> bool {
        match e {
            Expr::TypeCast(_, _) => true,
            Expr::BinOp(_, a, b) | Expr::Index(a, b) => expr(a) || expr(b),
            Expr::UnaryNeg(a) | Expr::UnaryNot(a) | Expr::UnaryPlus(a) => expr(a),
            Expr::TemplateString(a) => expr(a),
            Expr::Call(c, args) => expr(c) || args.iter().any(expr),
            Expr::Member(o, _) => expr(o),
            Expr::ObjectLit(fs) => fs.iter().any(|(_, v)| expr(v)),
            Expr::ArrayLit(es) => es.iter().any(expr),
            Expr::Ternary(a, b, c) => expr(a) || expr(b) || expr(c),
            Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
                expr(left) || expr(right)
            }
            Expr::OptionalChain { base, steps } => {
                expr(base)
                    || steps.iter().any(|st| match st {
                        anagama_syntax::ChainStep::Field { .. } => false,
                        anagama_syntax::ChainStep::Index { index, .. } => expr(index),
                        anagama_syntax::ChainStep::Call { args, .. } => args.iter().any(expr),
                    })
            }
            Expr::Sequence(es) => es.iter().any(expr),
            Expr::FnExpr { body, .. } => body.iter().any(stmt),
            Expr::IncDec { .. } => false,
            _ => false,
        }
    }
    fn stmt(s: &Stmt) -> bool {
        match &s.kind {
            StmtKind::VarDecl { init, .. } => expr(init),
            StmtKind::Assign { value, .. } => expr(value),
            StmtKind::ExprStmt(e) => expr(e),
            StmtKind::Return(Some(e)) => expr(e),
            StmtKind::If { cond, then, els } => {
                expr(cond) || then.iter().any(stmt) || els.iter().any(stmt)
            }
            StmtKind::While { cond, body } => expr(cond) || body.iter().any(stmt),
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => stmt(init) || expr(cond) || stmt(update) || body.iter().any(stmt),
            StmtKind::Block(ss) => ss.iter().any(stmt),
            StmtKind::Labeled { body, .. } => stmt(body),
            StmtKind::FnDecl { body, .. } => body.iter().any(stmt),
            _ => false,
        }
    }
    m.functions.iter().flat_map(|f| f.body.iter()).any(stmt) || m.toplevel.iter().any(stmt)
}

pub fn emit_module(m: &SyntaxModule) -> String {
    let mut out = String::from("\"use strict\";\n");
    for f in &m.functions {
        if f.exported {
            out.push_str("export ");
        }
        let params: Vec<String> = f.params.iter().map(|(n, _)| n.clone()).collect();
        let star = if f.generator { "*" } else { "" };
        out.push_str(&format!(
            "function{star} {}({}) {{\n",
            f.name,
            param_list(&params, f.rest, &f.defaults)
        ));
        emit_stmts(&f.body, 1, &mut out);
        out.push_str("}\n");
    }
    emit_stmts(&m.toplevel, 0, &mut out);
    out
}
