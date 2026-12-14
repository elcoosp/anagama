//! `anagama-dyn` spike (Q2 row): the `DynamicRealm` trait (ADR-50 exotic tail)
//! and an rquickjs-backed evaluation spike behind the `quickjs` feature.
//!
//! Default build (feature off): `NoopRealm` — every eval refuses with a
//! coded error. This is the honest unlinked state: the workspace gate
//! never pays the C build, and Auto-selection in oxide terms falls back
//! to the pool. With `--features quickjs`: real QuickJS-ng evaluation
//! with console capture. Go/no-go recorded in docs/ (see STATUS).

#[cfg(feature = "quickjs")]
use std::cell::RefCell;
#[cfg(feature = "quickjs")]
use std::rc::Rc;

pub trait DynamicRealm {
    /// Evaluate JS source; returns (printed lines, completion value display).
    fn eval(&mut self, source: &str) -> Result<(Vec<String>, String), String>;
    fn name(&self) -> &str;
}

/// Unlinked realm: refuses everything with a coded diagnostic.
pub struct NoopRealm;

impl DynamicRealm for NoopRealm {
    fn eval(&mut self, _source: &str) -> Result<(Vec<String>, String), String> {
        Err("DYN-NOLINK: no dynamic engine linked (build with --features quickjs)".into())
    }
    fn name(&self) -> &str {
        "noop"
    }
}

#[cfg(feature = "quickjs")]
pub struct QuickJsRealm {
    runtime: rquickjs::Runtime,
}

#[cfg(feature = "quickjs")]
impl QuickJsRealm {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            runtime: rquickjs::Runtime::new().map_err(|e| format!("runtime: {e:?}"))?,
        })
    }
}

#[cfg(feature = "quickjs")]
impl Default for QuickJsRealm {
    fn default() -> Self {
        Self::new().expect("quickjs runtime")
    }
}

#[cfg(feature = "quickjs")]
fn display_value(v: &rquickjs::Value<'_>) -> String {
    if let Some(i) = v.as_int() {
        return i.to_string();
    }
    match v.as_float() {
        Some(f) if v.is_number() => {
            if f == f.trunc() && f.abs() < 1e15 {
                format!("{}", f as i64)
            } else {
                format!("{f}")
            }
        }
        _ => match v.as_string() {
            Some(s) => s.to_string().unwrap_or_default(),
            None => match v.as_bool() {
                Some(b) => b.to_string(),
                None => "undefined".to_string(),
            },
        },
    }
}

#[cfg(feature = "quickjs")]
impl DynamicRealm for QuickJsRealm {
    fn eval(&mut self, source: &str) -> Result<(Vec<String>, String), String> {
        let ctx = rquickjs::Context::full(&self.runtime).map_err(|e| format!("context: {e:?}"))?;
        let lines: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let lines2 = lines.clone();
        let result = ctx.with(|ctx| {
            // console.log capture: replace global console with a collecting shim.
            let global = ctx.globals();
            let console =
                rquickjs::Object::new(ctx.clone()).map_err(|e| format!("console obj: {e:?}"))?;
            let log_lines = lines2.clone();
            let log_fn = rquickjs::Function::new(
                ctx.clone(),
                move |args: rquickjs::function::Rest<rquickjs::Value>| {
                    let parts: Vec<String> = args.0.iter().map(display_value).collect();
                    log_lines.borrow_mut().push(parts.join(" "));
                },
            )
            .map_err(|e| format!("console.log fn: {e:?}"))?;
            console
                .set("log", log_fn)
                .map_err(|e| format!("set log: {e:?}"))?;
            global
                .set("console", console)
                .map_err(|e| format!("set console: {e:?}"))?;
            let val: rquickjs::Value = ctx.eval(source).map_err(|e| format!("eval: {e:?}"))?;
            let shown = display_value(&val);
            Ok(shown)
        });
        match result {
            Ok(shown) => Ok((lines.borrow().clone(), shown)),
            Err(e) => Err(e),
        }
    }
    fn name(&self) -> &str {
        "quickjs-full"
    }
}

/// Convenience constructor honoring the feature flag.
pub fn default_realm() -> Box<dyn DynamicRealm> {
    #[cfg(feature = "quickjs")]
    {
        Box::new(QuickJsRealm::default())
    }
    #[cfg(not(feature = "quickjs"))]
    {
        Box::new(NoopRealm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_realm_refuses_honestly() {
        let mut r = NoopRealm;
        let err = r.eval("1+1").unwrap_err();
        assert!(err.contains("DYN-NOLINK"), "{err}");
    }

    #[cfg(feature = "quickjs")]
    #[test]
    fn quickjs_evals_and_captures_console() {
        let mut r = QuickJsRealm::new().unwrap();
        let (lines, shown) = r
            .eval("function fib(n){return n<2?n:fib(n-1)+fib(n-2);} console.log(fib(15)); fib(10)")
            .unwrap();
        assert_eq!(lines, vec!["610"]);
        assert_eq!(shown, "55");
        let (lines2, _) = r.eval("console.log('a' + 1); [1,2,3].length").unwrap();
        assert_eq!(lines2, vec!["a1"]);
    }
}
