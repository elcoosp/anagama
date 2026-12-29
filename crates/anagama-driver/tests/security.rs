//! Adversarial security regression corpus covering the parser, JSON,
//! regex engine, module loader and host boundary.

use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn json_adversarial_corpus_is_bounded_and_never_panics() {
    let malformed = [
        "",
        "{",
        "[",
        "\"",
        "\"abc",
        "\"\\u12\"",
        "\"a\u{1}b\"",
        "+1",
        "01",
        "1.",
        ".5",
        "1e",
        "-",
        "[1,]",
        "{\"a\":1,}",
        "{\"a\" 1}",
        "{\"a\":1} trailing",
        "nul",
        "NaN",
        "{1:2}",
        "[1 2]",
        "\"\\q\"",
    ];
    for bad in malformed {
        let run = catch_unwind(AssertUnwindSafe(|| {
            let a = anagama_interp::parse_json(bad);
            let b = anagama_interp::parse_json_with_source(bad);
            (a.is_err(), b.is_err())
        }));
        let (a, b) = run.unwrap_or_else(|_| panic!("JSON parser panicked on {bad:?}"));
        assert!(a, "parse_json accepted {bad:?}");
        assert!(b, "parse_json_with_source accepted {bad:?}");
    }

    let deep_arr = format!("{}{}", "[".repeat(20_000), "]".repeat(20_000));
    let deep_obj = format!("{}1{}", "{\"a\":".repeat(5_000), "}".repeat(5_000));
    for deep in [deep_arr, deep_obj] {
        assert!(anagama_interp::parse_json(&deep).is_err());
        assert!(anagama_interp::parse_json_with_source(&deep).is_err());
    }

    // A wide object must stay linear (indexed insert) and preserve key
    // order/source parity.
    let wide = format!(
        "{{{}}}",
        (0..5_000)
            .map(|i| format!("\"k{i}\":{i}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let parsed = anagama_interp::parse_json(&wide).expect("wide object");
    let anagama_interp::Json::Obj(map) = &parsed else {
        panic!("wide object did not parse as an object");
    };
    assert_eq!(map.keys().count(), 5_000);
    let (parsed_src, src) = anagama_interp::parse_json_with_source(&wide).expect("wide source");
    let anagama_interp::Json::Obj(map_src) = &parsed_src else {
        panic!("wide source object did not parse as an object");
    };
    assert_eq!(map_src.keys().count(), 5_000);
    assert_eq!(src.get("k4999").raw(), Some("4999"));
}

#[test]
fn regex_nesting_and_backtracking_are_bounded() {
    let nested = format!("{}a{}", "(?=".repeat(600), ")".repeat(600));
    let err = catch_unwind(AssertUnwindSafe(|| {
        anagama_interp::regex::compile(&nested, "").err()
    }))
    .expect("regex compiler panicked on deep nesting")
    .expect("deep regex nesting must be rejected");
    assert!(err.contains("nesting too deep"), "{err}");

    let nested_v = format!("(?={}a{})", "[".repeat(600), "]".repeat(600));
    catch_unwind(AssertUnwindSafe(|| {
        let _ = anagama_interp::regex::compile(&nested_v, "v");
    }))
    .expect("regex compiler panicked on nested v classes");

    let subject = format!("{}!", "a".repeat(2_000));
    let started = std::time::Instant::now();
    let res = catch_unwind(AssertUnwindSafe(|| {
        anagama_interp::regex::host_test("(?=(a+)+$)", "", &subject)
    }))
    .expect("backtracking regex panicked");
    assert!(!res.unwrap_or(false));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "backtracking budget did not bound ReDoS attempt"
    );

    let huge = anagama_interp::regex::compile("a{1000000000}", "");
    assert!(huge.is_ok(), "clamped quantifier should compile");
    assert!(!anagama_interp::regex::host_test("a{1000000000}", "", "aaa").unwrap());
}

#[test]
fn syntax_adversarial_corpus_is_bounded() {
    let corpus: Vec<(String, bool)> = vec![
        (
            format!("{}1{}", "(".repeat(20_000), ")".repeat(20_000)),
            true,
        ),
        (
            format!("{}1{}", "[".repeat(20_000), "]".repeat(20_000)),
            true,
        ),
        (
            format!("const x = {}1{};", "(".repeat(5_000), ")".repeat(5_000)),
            true,
        ),
        (format!("{}x", "!".repeat(20_000)), true),
        (format!("1{}", "?1:1".repeat(5_000)), true),
        (format!("const x = `${{{}`;", "`".repeat(1_000)), false),
        ("\0\0\u{feff}function".to_string(), false),
        ("const = ;".to_string(), false),
        ("class { # }".to_string(), false),
        (
            format!(
                "const s = `{}`; const r = /{}/g;",
                "${a}".repeat(2_000),
                "[".repeat(2_000)
            ),
            false,
        ),
    ];
    for (src, expect_deep) in corpus {
        let run = catch_unwind(AssertUnwindSafe(|| {
            let a = anagama_syntax::parse_source(&src);
            let b = anagama_syntax::parse_source_keep_await(&src);
            let c = anagama_syntax::parse_source_with_module_kind(
                &src,
                anagama_syntax::PathModuleKind::Module,
                anagama_syntax::ForOfLowering::IteratorProtocol,
            );
            (a, b, c)
        }));
        assert!(
            run.is_ok(),
            "syntax parser panicked on adversarial input (len {})",
            src.len()
        );
        let (a, b, c) = run.unwrap();
        if expect_deep {
            assert!(
                a.errors
                    .iter()
                    .chain(b.errors.iter())
                    .chain(c.errors.iter())
                    .any(|e| e.contains("nested too deeply")),
                "deep input did not produce a bounded-depth error"
            );
        }
    }
}

#[test]
fn d0_module_loader_rejects_import_target_escape_and_overlap() {
    use anagama_host::SimHost;
    use anagama_lower_dyn::{DynVm, lower_dyn};

    let out = anagama_syntax::parse_source(
        "try { require(\"#escape\"); } catch (e) { console.log(e.code); }\n\
         try { require(\"#a\"); } catch (e) { console.log(e.code); }\n\
         try { require(\"pkg/../../outside.js\"); } catch (e) { console.log(e.code || e.name); }\n",
    );
    let m = lower_dyn(&out.module).expect("lower d0");
    let host = SimHost::new(0)
        .with_file(
            "/modtest/package.json",
            r##"{"imports":{"#escape":"./../outside.js","#a*a":"./x.js"}}"##,
        )
        .with_file("/modtest/outside.js", "module.exports = 'secret';")
        .with_file("/modtest/x.js", "module.exports = 'x';")
        .with_file("/modtest/outside.js", "module.exports = 'secret';");
    let mut vm = DynVm::new(&m)
        .with_host(Box::new(host))
        .with_base_dir(std::path::PathBuf::from("/modtest"));
    vm.call("main", &[]).expect("d0 run");
    assert_eq!(
        vm.output,
        vec![
            "ERR_INVALID_PACKAGE_TARGET",
            "ERR_PACKAGE_IMPORT_NOT_DEFINED",
            "ERR_MODULE_NOT_FOUND",
        ]
    );
}

#[test]
fn d0_never_panics_on_deep_json_and_regex_programs() {
    use anagama_host::SimHost;
    use anagama_lower_dyn::{DynVm, lower_dyn};

    let src = "const deep = '['.repeat(2000) + ']'.repeat(2000);\n\
               try { JSON.parse(deep); console.log('parsed'); } catch (e) { console.log(e.name); }\n\
               const bad = '(?='.repeat(600) + 'a' + ')'.repeat(600);\n\
               try { new RegExp(bad); console.log('ok'); } catch (e) { console.log(e.name); }\n";
    let out = anagama_syntax::parse_source(src);
    let m = lower_dyn(&out.module).expect("lower d0");
    let run = catch_unwind(AssertUnwindSafe(|| {
        let mut vm = DynVm::new(&m)
            .with_host(Box::new(SimHost::new(0)))
            .with_base_dir(std::path::PathBuf::from("/modtest"));
        let _ = vm.call("main", &[]);
        vm.output
    }));
    let output = run.expect("D0 panicked on deep JSON/regex");
    assert_eq!(output, vec!["SyntaxError", "SyntaxError"]);
}
