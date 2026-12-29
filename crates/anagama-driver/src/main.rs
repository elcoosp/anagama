use anagama_driver::{compile_clif, compile_source, run_t0};
use std::io::Read as _;
use std::process::ExitCode;

/// Maximum source file size the CLI will load. Bounds allocation from a
/// hostile or accidentally huge input file.
const MAX_SOURCE_BYTES: u64 = 32 * 1024 * 1024;

fn read_source_limited(path: &str) -> std::io::Result<String> {
    let file = std::fs::File::open(path)?;
    let mut text = String::new();
    file.take(MAX_SOURCE_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_SOURCE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("source exceeds {MAX_SOURCE_BYTES} bytes"),
        ));
    }
    Ok(text)
}


fn usage_text() -> String {
    format!(
        "\
anagama {} - TypeScript-native engine driver

USAGE:
  anagama run <file.ts> [OPTIONS]
  anagama build <file.ts> [OPTIONS]
  anagama explain <file.ts>
  anagama --help | --version

RUN OPTIONS:
  --tier <TIER>            Execution tier: t0 (default, sealed interpreter), lir,
                           clif, d0, d1, patch, both
  --opt                    Run the aegraph optimizer before the selected tier
  --coverage[=text|json|html], --coverage-json, --coverage-html
                           D0-only coverage report (default format: text)
  --coverage-out <file>    Write the coverage report to a file instead of stderr
  --profile                D0-only execution profile

BUILD OPTIONS:
  --out <dir>              Output directory (default: anagama-out)
  --native                 Link a native executable using the host runtime
  --wasm                   Emit a wasm module

EXAMPLES:
  anagama run hello.ts
  anagama run hello.ts --tier d0 --coverage
  anagama build hello.ts --out out --native
  anagama build hello.ts --out out --wasm
  anagama explain hello.ts",
        env!("CARGO_PKG_VERSION")
    )
}

fn help() -> ! {
    println!("{}", usage_text());
    std::process::exit(0)
}

fn usage_error() -> ! {
    eprintln!("{}", usage_text());
    std::process::exit(2)
}

fn main() -> ExitCode {
    // Run the whole CLI on a big-stack thread: the oxc parser
    // recurses on deeply nested source (50k parens abort on the
    // 8MB main stack — Batch DZ probe) and our converter guards
    // only fire after parsing succeeds. Library callers remain
    // bound by their own thread stacks (recorded contract).
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn_scoped(scope, real_main)
            .expect("spawn CLI big-stack thread");
        handle.join().expect("CLI thread panicked")
    })
}

fn real_main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        usage_error();
    }
    match args[1].as_str() {
        "-h" | "--help" | "help" => help(),
        "-V" | "--version" => {
            println!("anagama {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    if args.len() >= 3 && matches!(args[2].as_str(), "-h" | "--help") {
        help();
    }
    if args.len() < 3 {
        usage_error();
    }
    let cmd = args[1].as_str();
    if !matches!(cmd, "run" | "build" | "explain") {
        eprintln!("anagama: unknown command {cmd}");
        usage_error();
    }
    let file = args[2].clone();
    let flag = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    let source = match read_source_limited(&file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("anagama: cannot read {file}: {e}");
            return ExitCode::from(1);
        }
    };
    if let Some(bad) = args.iter().find(|a| {
        a.starts_with("--coverage=")
            && a.as_str() != "--coverage=json"
            && a.as_str() != "--coverage=text"
            && a.as_str() != "--coverage=html"
    }) {
        eprintln!(
            "anagama run: unknown coverage format {bad} (use --coverage=text, --coverage=json, or --coverage=html)"
        );
        return ExitCode::from(2);
    }
    let coverage_html = args
        .iter()
        .any(|a| a == "--coverage=html" || a == "--coverage-html");
    let coverage_json = args
        .iter()
        .any(|a| a == "--coverage=json" || a == "--coverage-json");
    let coverage = coverage_html
        || coverage_json
        || args
            .iter()
            .any(|a| a == "--coverage" || a == "--coverage=text");
    let coverage_out = flag("--coverage-out").or_else(|| {
        args.iter()
            .find_map(|a| a.strip_prefix("--coverage-out=").map(str::to_string))
    });
    if coverage_out.is_some() && !coverage {
        eprintln!("anagama run: --coverage-out requires --coverage[=text|json|html]");
        return ExitCode::from(2);
    }
    let profile = args.iter().any(|a| a == "--profile");
    let tier_flag = flag("--tier");
    if cmd == "run" && (coverage || profile) && matches!(tier_flag.as_deref(), Some(t) if t != "d0")
    {
        eprintln!("anagama run: --coverage/--profile are D0-only (pass --tier d0)");
        return ExitCode::from(2);
    }
    // Coverage/profile default to the D0 VM when no tier is named.
    let d0_run = cmd == "run"
        && (tier_flag.as_deref() == Some("d0") || ((coverage || profile) && tier_flag.is_none()));
    if d0_run {
        // D0 runs async functions as native frames (await kept). Use
        // the resolved TS path so Error.stack positions carry a real
        // file path, matching Node's absolute frame paths.
        let source_path =
            std::fs::canonicalize(&file).unwrap_or_else(|_| std::path::PathBuf::from(&file));
        let outcome = anagama_syntax::parse_source_with_path_keep_await(&source, &source_path);
        let hard: Vec<&String> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            for e in &hard {
                eprintln!("anagama: {e}");
            }
            return ExitCode::from(1);
        }
        return match anagama_lower_dyn::lower_dyn(&outcome.module) {
            Ok(m) => {
                // Big-stack thread: deep recursion (thousands of
                // frames) works; default-thread VMs stay at the
                // conservative MAX_CALL_DEPTH (Batch DW).
                let base_dir = source_path
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| std::path::PathBuf::from("."));
                let source_path_str = source_path.to_string_lossy().into_owned();
                let (output, result, coverage_report, profile_report) =
                    anagama_lower_dyn::on_big_stack(&m, |vm| {
                        let mut vm = vm
                            .with_host(Box::new(anagama_host::RealHost::allow_all()))
                            .with_base_dir(base_dir.clone());
                        if coverage {
                            vm = vm.with_coverage();
                        }
                        if profile {
                            vm = vm.with_profile();
                        }
                        // Value is !Send (Rc interiors): reduce to () here.
                        let r = vm.call("__anagama_toplevel__", &[]).map(|_| ());
                        let coverage_report = if coverage_html {
                            vm.coverage_html_report(&source_path_str, Some(&source))
                        } else if coverage_json {
                            vm.coverage_json_report()
                        } else {
                            vm.coverage_report()
                        };
                        (vm.output.clone(), r, coverage_report, vm.profile_report())
                    });
                if let Some(report) = coverage_report {
                    if let Some(path) = &coverage_out {
                        if let Err(e) = std::fs::write(path, report) {
                            eprintln!("anagama run: cannot write coverage report {path}: {e}");
                            return ExitCode::from(1);
                        }
                    } else {
                        eprint!("{report}");
                    }
                }
                if let Some(report) = profile_report {
                    eprint!("{report}");
                }
                match result {
                    Ok(_) => {
                        for l in &output {
                            println!("{l}");
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        // Batch PAD (U1): flush buffered output before
                        // the fatal error (Node prints logs first).
                        for l in &output {
                            println!("{l}");
                        }
                        eprintln!("anagama run (d0): {e}");
                        ExitCode::from(1)
                    }
                }
            }
            Err(es) => {
                for e in &es {
                    eprintln!("anagama: {e}");
                }
                ExitCode::from(1)
            }
        };
    }
    if cmd == "run" && flag("--tier").as_deref() == Some("d1") {
        use anagama_cg::Backend as _;
        // D1/LIR cannot lower the iterator-protocol for-of yet, so it
        // keeps the legacy index-loop desugar (PAH51).
        let outcome = anagama_syntax::parse_source_with_path_for_of(
            &source,
            std::path::Path::new(&file),
            anagama_syntax::ForOfLowering::IndexLoop,
        );
        let hard: Vec<&String> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            for e in &hard {
                eprintln!("anagama: {e}");
            }
            return ExitCode::from(1);
        }
        // D1 boxed AOT (numeric + string/bool-print slice) via Cranelift:
        // DynModule bytecode -> LIR -> ClifBackend, entry "main".
        let run = (|| -> Result<(), String> {
            let dynm = anagama_lower_dyn::lower_dyn(&outcome.module).map_err(|e| e.join("; "))?;
            let lir = anagama_lower_dyn::d1::lower_dyn_to_lir(&dynm)?;
            let mut c = anagama_cg_clif::ClifBackend.compile(&lir)?;
            c.call("main", &[])?;
            Ok(())
        })();
        return match run {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("anagama run (d1): {e}");
                ExitCode::from(1)
            }
        };
    }
    // T0 is the semantic oracle over TIR: run it without requiring LIR
    // support (Batch PAH48 integrity statics are T0-only).
    if cmd == "run" && matches!(flag("--tier").as_deref(), Some("t0") | None) {
        let tir = match anagama_driver::compile_tir_source(&source) {
            Ok(m) => m,
            Err(errs) => {
                for e in &errs {
                    eprintln!("anagama: {e}");
                }
                return ExitCode::from(1);
            }
        };
        return match anagama_driver::run_t0_module(
            &tir,
            "main",
            &[],
            Some(Box::new(anagama_host::RealHost::allow_all())),
        ) {
            Ok((_, lines)) => {
                for l in lines {
                    println!("{l}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("anagama run (t0): {e}");
                ExitCode::from(1)
            }
        };
    }
    let started = std::time::Instant::now();
    let pipeline = match compile_source(&source) {
        Ok(p) => p,
        Err(errs) => {
            for e in &errs {
                eprintln!("anagama: {e}");
            }
            return ExitCode::from(1);
        }
    };
    let pipeline = if args.iter().any(|a| a == "--opt") {
        let (lir, stats) = anagama_opt::optimize_module(&pipeline.lir);
        eprintln!(
            "anagama: aegraph opt pure={} nodes={} cse={} rewrites={} insts {}->{}",
            stats.pure_insts,
            stats.nodes_added,
            stats.cse_hits,
            stats.rewrites,
            stats.insts_before,
            stats.insts_after
        );
        anagama_driver::Pipeline { lir, ..pipeline }
    } else {
        pipeline
    };
    match cmd {
        "run" => {
            let tier = flag("--tier").unwrap_or_else(|| "t0".into());
            let res: Result<(), String> = (|| {
                match tier.as_str() {
                    "t0" => {
                        let (_, lines) = anagama_driver::run_t0_with_host(
                            &pipeline,
                            "main",
                            &[],
                            Some(Box::new(anagama_host::RealHost::allow_all())),
                        )?;
                        for l in lines {
                            println!("{l}");
                        }
                        Ok(())
                    }
                    "lir" => {
                        let (_, lines) = anagama_driver::run_lir_ref_with_host(
                            &pipeline,
                            "main",
                            &[],
                            Some(Box::new(anagama_host::RealHost::allow_all())),
                        )?;
                        for l in lines {
                            println!("{l}");
                        }
                        Ok(())
                    }
                    "clif" => {
                        let mut c = compile_clif(&pipeline)?;
                        c.call("main", &[])?;
                        Ok(())
                    }
                    "patch" => {
                        anagama_cg_patch::register_host(
                            "anagama_print_num",
                            anagama_cg_clif::host::anagama_print_num as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_print_bool",
                            anagama_cg_clif::host::anagama_print_bool as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_print_str",
                            anagama_cg_clif::host::anagama_print_str as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_print_obj",
                            anagama_cg_clif::host::anagama_print_obj as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_print_arr",
                            anagama_cg_clif::host::anagama_print_arr as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_alloc_arr",
                            anagama_cg_clif::host::anagama_alloc_arr as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_alloc_obj",
                            anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_rem_f",
                            anagama_cg_clif::host::anagama_rem_f as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_pow_f",
                            anagama_cg_clif::host::anagama_pow_f as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_typeof_arridx",
                            anagama_cg_clif::host::anagama_typeof_arridx as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_typeof_dyn",
                            anagama_cg_clif::host::anagama_typeof_dyn as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_eq_dyn",
                            anagama_cg_clif::host::anagama_eq_dyn as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_same_value_dyn",
                            anagama_cg_clif::host::anagama_same_value_dyn as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_dyn_index",
                            anagama_cg_clif::host::anagama_dyn_index as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_guard_check",
                            anagama_cg_clif::host::anagama_guard_check as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_array_oob",
                            anagama_cg_clif::host::anagama_array_oob as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_load_global",
                            anagama_cg_clif::host::anagama_load_global as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_store_global",
                            anagama_cg_clif::host::anagama_store_global as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_json_stringify_shape",
                            anagama_cg_clif::anagama_json_stringify_shape as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_json_parse_shape",
                            anagama_cg_clif::anagama_json_parse_shape as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_json_decode_into_shape",
                            anagama_cg_clif::anagama_json_decode_into_shape as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_print_phibool",
                            anagama_cg_clif::host::anagama_print_phibool as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_concat",
                            anagama_cg_clif::host::anagama_str_concat as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_eq",
                            anagama_cg_clif::host::anagama_str_eq as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_char_at",
                            anagama_cg_clif::host::anagama_str_char_at as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_utf16_len",
                            anagama_cg_clif::host::anagama_utf16_len as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_json_escape_str",
                            anagama_cg_clif::host::anagama_json_escape_str as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_upper",
                            anagama_cg_clif::host::anagama_str_upper as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_lower",
                            anagama_cg_clif::host::anagama_str_lower as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_trim",
                            anagama_cg_clif::host::anagama_str_trim as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_trim_start",
                            anagama_cg_clif::host::anagama_str_trim_start as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_trim_end",
                            anagama_cg_clif::host::anagama_str_trim_end as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_includes",
                            anagama_cg_clif::host::anagama_str_includes as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_slice",
                            anagama_cg_clif::host::anagama_str_slice as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_index_of",
                            anagama_cg_clif::host::anagama_str_index_of as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_last_index_of",
                            anagama_cg_clif::host::anagama_str_last_index_of as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_starts_with",
                            anagama_cg_clif::host::anagama_str_starts_with as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_ends_with",
                            anagama_cg_clif::host::anagama_str_ends_with as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_parse_num",
                            anagama_cg_clif::host::anagama_parse_num as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_char_code",
                            anagama_cg_clif::host::anagama_str_char_code as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_repeat",
                            anagama_cg_clif::host::anagama_str_repeat as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_pad",
                            anagama_cg_clif::host::anagama_str_pad as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_char",
                            anagama_cg_clif::host::anagama_str_char as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_replace",
                            anagama_cg_clif::host::anagama_str_replace as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_substring",
                            anagama_cg_clif::host::anagama_str_substring as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_at",
                            anagama_cg_clif::host::anagama_str_at as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_str_split",
                            anagama_cg_clif::host::anagama_str_split as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_arr_index_of",
                            anagama_cg_clif::host::anagama_arr_index_of as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_arr_includes",
                            anagama_cg_clif::host::anagama_arr_includes as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_arr_join",
                            anagama_cg_clif::host::anagama_arr_join as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_int_to_str",
                            anagama_cg_clif::host::anagama_int_to_str as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_num_to_str",
                            anagama_cg_clif::host::anagama_num_to_str as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_bool_to_str",
                            anagama_cg_clif::host::anagama_bool_to_str as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_abs",
                            anagama_cg_clif::host::anagama_math_abs as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_floor",
                            anagama_cg_clif::host::anagama_math_floor as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_ceil",
                            anagama_cg_clif::host::anagama_math_ceil as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_sqrt",
                            anagama_cg_clif::host::anagama_math_sqrt as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_min",
                            anagama_cg_clif::host::anagama_math_min as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_max",
                            anagama_cg_clif::host::anagama_math_max as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_imul",
                            anagama_cg_clif::host::anagama_math_imul as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_pow",
                            anagama_cg_clif::host::anagama_math_pow as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_round",
                            anagama_cg_clif::host::anagama_math_round as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_trunc",
                            anagama_cg_clif::host::anagama_math_trunc as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_sign",
                            anagama_cg_clif::host::anagama_math_sign as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_hypot",
                            anagama_cg_clif::host::anagama_math_hypot as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_log",
                            anagama_cg_clif::host::anagama_math_log as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_exp",
                            anagama_cg_clif::host::anagama_math_exp as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_sin",
                            anagama_cg_clif::host::anagama_math_sin as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_cos",
                            anagama_cg_clif::host::anagama_math_cos as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_math_tan",
                            anagama_cg_clif::host::anagama_math_tan as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_now_ms",
                            anagama_cg_clif::host::anagama_now_ms as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_random_f64",
                            anagama_cg_clif::host::anagama_random_f64 as *const () as usize,
                        );
                        anagama_cg_patch::register_host(
                            "anagama_read_file",
                            anagama_cg_clif::host::anagama_read_file as *const () as usize,
                        );
                        let backend = anagama_cg_patch::PatchBackend;
                        let mut c = anagama_cg::Backend::compile(&backend, &pipeline.lir)?;
                        c.call("main", &[])?;
                        Ok(())
                    }
                    "both" => {
                        let (_, lines) = run_t0(&pipeline, "main", &[])?;
                        for l in lines {
                            println!("{l}");
                        }
                        // --- tier separator on stderr so stdout stays comparable per-tier
                        eprintln!("--- clif ---");
                        let mut c = compile_clif(&pipeline)?;
                        c.call("main", &[])?;
                        Ok(())
                    }
                    other => Err(format!("unknown tier {other}")),
                }
            })();
            match res {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("anagama run: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "build" => {
            let outdir = flag("--out").unwrap_or_else(|| "anagama-out".into());
            if let Err(e) = std::fs::create_dir_all(&outdir) {
                eprintln!("anagama build: {e}");
                return ExitCode::from(1);
            }
            let stem = std::path::Path::new(&file)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let writes = [
                (format!("{outdir}/{stem}.tir.txt"), pipeline.tir.to_text()),
                (format!("{outdir}/{stem}.lir.txt"), pipeline.lir.to_text()),
                (
                    format!("{outdir}/{stem}.explain.txt"),
                    anagama_claims::render_explain(&anagama_claims::explain(
                        &pipeline.tir,
                        &pipeline.placements,
                        &pipeline.resolved.source,
                    )),
                ),
            ];
            for (path, content) in writes {
                if let Err(e) = std::fs::write(&path, content) {
                    eprintln!("anagama build: write {path}: {e}");
                    return ExitCode::from(1);
                }
            }
            let native = args.iter().any(|a| a == "--native");
            let obj_path = format!("{outdir}/{stem}.o");
            // anagama-store no-op fast path (non-native): identical LIR under the
            // same interface hash skips object emit entirely.
            let store =
                anagama_store::Store::open(&std::path::Path::new(&outdir).join(".anagama-store"))
                    .ok();
            let lir_text = pipeline.lir.to_text();
            let deps = vec![pipeline.syntax.interface_hash()];
            let store_hit = !native
                && store
                    .as_ref()
                    .map(|s| s.is_noop(&stem, &deps, lir_text.as_bytes()))
                    .unwrap_or(false)
                && std::path::Path::new(&obj_path).exists();
            if store_hit {
                println!("store hit (no-op rebuild): {stem}");
            } else {
                let emit_res = if native {
                    anagama_cg_clif::emit_object_named(
                        &pipeline.lir,
                        std::path::Path::new(&obj_path),
                        true,
                        Some(("main", "anagama_main")),
                    )
                } else {
                    anagama_cg_clif::emit_object_ex(
                        &pipeline.lir,
                        std::path::Path::new(&obj_path),
                        true,
                    )
                };
                if let Err(e) = emit_res {
                    eprintln!("anagama build: object emit failed: {e}");
                    return ExitCode::from(1);
                }
                if let Some(s) = &store
                    && !native
                {
                    let _ = s.store_if_new(&stem, &deps, lir_text.as_bytes());
                }
            }
            if native {
                match native_link(&obj_path, &outdir, &stem) {
                    Ok(size) => println!("native binary: {outdir}/{stem} ({size} bytes)"),
                    Err(e) => {
                        eprintln!("anagama build --native: {e}");
                        return ExitCode::from(1);
                    }
                }
            }
            if args.iter().any(|a| a == "--wasm") {
                match anagama_cg_patch::compile_wasm(&pipeline.lir) {
                    Ok(bytes) => {
                        let path = format!("{outdir}/{stem}.wasm");
                        if let Err(e) = std::fs::write(&path, &bytes) {
                            eprintln!("anagama build --wasm: write {path}: {e}");
                            return ExitCode::from(1);
                        }
                        println!("wasm module: {path} ({} bytes)", bytes.len());
                    }
                    Err(e) => {
                        eprintln!("anagama build --wasm: {e}");
                        return ExitCode::from(1);
                    }
                }
            }
            println!(
                "built {stem}: oracle={} hash={} in {:?} (tir/lir/object in {outdir})",
                pipeline.resolved.source,
                pipeline.syntax.interface_hash(),
                started.elapsed()
            );
            ExitCode::SUCCESS
        }
        "explain" => {
            print!(
                "{}",
                anagama_claims::render_explain(&anagama_claims::explain(
                    &pipeline.tir,
                    &pipeline.placements,
                    &pipeline.resolved.source
                ))
            );
            println!("interface_hash: {}", pipeline.syntax.interface_hash());
            println!("oracle: {}", pipeline.resolved.source);
            if !pipeline.semantic_diagnostics.is_empty() {
                println!(
                    "semantic diagnostics ({}):",
                    pipeline.semantic_diagnostics.len()
                );
                for d in &pipeline.semantic_diagnostics {
                    println!("  {d}");
                }
            }
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("anagama: unknown command {other}");
            usage_error()
        }
    }
}

/// Link a runnable native binary: object (entry renamed to anagama_main) +
/// C shim + the anagama-cg-clif host rlib built by cargo.
fn find_workspace_root() -> Result<std::path::PathBuf, String> {
    if let Ok(r) = std::env::var("ANAGAMA_WORKSPACE_ROOT") {
        return Ok(std::path::PathBuf::from(r));
    }
    // Walk ancestors of the exe and of the cwd looking for the anagama-cg-clif
    // crate. (The previous fixed-depth ancestor guess broke whenever the
    // target dir was not <root>/target/<profile>.)
    let mut starts: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        starts.push(exe);
    }
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    for start in &starts {
        for anc in start.ancestors() {
            if anc.join("crates/anagama-cg-clif/Cargo.toml").exists() {
                return Ok(anc.to_path_buf());
            }
        }
    }
    Err("cannot locate workspace root (set ANAGAMA_WORKSPACE_ROOT)".into())
}

fn native_link(obj_path: &str, outdir: &str, stem: &str) -> Result<u64, String> {
    let root = find_workspace_root()?;
    // Host runtime as a staticlib via a tiny shim crate in the outdir:
    // native objects only (rlib carries rustc bitcode Apple ld rejects).
    let shim = std::path::Path::new(outdir).join("host-shim");
    std::fs::create_dir_all(shim.join("src")).map_err(|e| e.to_string())?;
    let clif_path = root.join("crates/anagama-cg-clif");
    std::fs::write(
        shim.join("Cargo.toml"),
        format!(
            "[package]\nname = \"anagama-host-shim\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ncrate-type = [\"staticlib\"]\n[dependencies]\nanagama-cg-clif = {{ path = \"{}\" }}\n[profile.release]\nlto = false\n",
            clif_path.display()
        ),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        shim.join("src/lib.rs"),
        "pub use anagama_cg_clif::host::*;\n",
    )
    .map_err(|e| e.to_string())?;
    // Absolute: cargo resolves a relative CARGO_TARGET_DIR against the
    // shim's cwd, which would double a relative outdir (out/host-shim/
    // out/host-shim/target) and leave the archive path linked below empty.
    let shim_target = std::path::absolute(shim.join("target")).map_err(|e| e.to_string())?;
    let st = std::process::Command::new("cargo")
        .args(["build", "--release"])
        .current_dir(&shim)
        // Pin the shim target dir: an inherited CARGO_TARGET_DIR would
        // move the archive away from the path linked below.
        .env("CARGO_TARGET_DIR", shim_target)
        .status()
        .map_err(|e| format!("cargo build host shim: {e}"))?;
    if !st.success() {
        return Err("cargo build host shim failed".into());
    }
    let archive = shim.join("target/release/libanagama_host_shim.a");
    // Link via rustc (drives the system linker with correct flags).
    let c_path = format!("{outdir}/anagama_main.rs");
    std::fs::write(
        &c_path,
        "unsafe extern \"C\" { fn anagama_main(); }\nfn main() { unsafe { anagama_main() } }\n",
    )
    .map_err(|e| e.to_string())?;
    let out_bin = format!("{outdir}/{stem}");
    let mut cmd = std::process::Command::new("rustc");
    cmd.args([
        &c_path,
        "-C",
        &format!("link-arg={obj_path}"),
        "-C",
        &format!("link-arg={}", archive.display()),
        // Ship like other release artifacts: optimized + symbol-stripped.
        // (ADR-24 full-runtime tier is measured on the shipped binary.)
        "-C",
        "opt-level=3",
        "-C",
        "strip=symbols",
        "-o",
        &out_bin,
        "--edition",
        "2024",
    ]);
    let st = cmd.status().map_err(|e| format!("rustc link: {e}"))?;
    if !st.success() {
        return Err("rustc link failed".into());
    }
    Ok(std::fs::metadata(&out_bin).map(|m| m.len()).unwrap_or(0))
}
