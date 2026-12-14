//! `anagama-db`: real Salsa query graph + analysis units (ADR-12/29/30).
//! Early cutoff keys on ADR-30 interface hashes: body-only edits leave
//! `interface_hash` verified-equal, so dependents keyed on it are not redone.

#[salsa::db]
pub trait AnagamaDb: salsa::Database {}

#[salsa::db]
#[derive(Clone, Default)]
pub struct DbImpl {
    storage: salsa::Storage<Self>,
}

#[salsa::db]
impl salsa::Database for DbImpl {}

#[salsa::db]
impl AnagamaDb for DbImpl {}

#[salsa::input]
pub struct Source {
    #[returns(deref)]
    pub text: String,
}

#[salsa::tracked(returns(ref))]
pub fn syntax_module(db: &dyn AnagamaDb, src: Source) -> anagama_syntax::SyntaxModule {
    anagama_syntax::parse_source(src.text(db)).module
}

#[salsa::tracked(returns(ref))]
pub fn interface_hash(db: &dyn AnagamaDb, src: Source) -> String {
    syntax_module(db, src).interface_hash()
}

#[salsa::tracked(returns(ref))]
pub fn placements(db: &dyn AnagamaDb, src: Source) -> Vec<anagama_seal::Placement> {
    anagama_seal::classify(syntax_module(db, src))
}

#[salsa::tracked(returns(ref))]
pub fn tir_module(db: &dyn AnagamaDb, src: Source) -> Result<anagama_tir::Module, Vec<String>> {
    let module = syntax_module(db, src);
    let resolved = anagama_types::from_syntax(module, "anagama-db:syntax-oracle");
    anagama_lower::lower_module(module, &resolved)
}

#[salsa::tracked(returns(ref))]
pub fn lir_module(db: &dyn AnagamaDb, src: Source) -> Result<anagama_lir::LirModule, Vec<String>> {
    match tir_module(db, src) {
        Ok(tir) => anagama_lir::lower_module(tir),
        Err(e) => Err(e.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use salsa::Setter;
    #[test]
    fn early_cutoff_at_interface_hash() {
        let mut db = DbImpl::default();
        let src1 = Source::new(
            &db,
            "export function fib(n: number): number { return n; }\n".to_string(),
        );
        let h1 = interface_hash(&db, src1).clone();
        let _ = tir_module(&db, src1).clone();
        src1.set_text(&mut db)
            .to("export function fib(n: number): number { return n + 1; }\n".to_string());
        let h2 = interface_hash(&db, src1).clone();
        assert_eq!(
            h1, h2,
            "body-only edit must keep ADR-30 interface hash (early cutoff key)"
        );
        src1.set_text(&mut db)
            .to("export function fib(n: string): number { return 1; }\n".to_string());
        assert_ne!(h1, interface_hash(&db, src1).clone());
        src1.set_text(&mut db).to("export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1); }\nconsole.log(fib(3));\n".to_string());
        let tir = tir_module(&db, src1).clone().unwrap();
        assert!(tir.function("fib").is_some());
        let lir = lir_module(&db, src1).clone().unwrap();
        anagama_lir::validate(&lir).unwrap();
    }
}
