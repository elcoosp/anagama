use std::process::ExitCode;
use tsn_driver::{compile_clif, compile_source, run_t0};

fn usage() -> ! {
    eprintln!(
        "usage:\n  tsn run <file.ts> [--tier t0|lir|clif|d0|d1|patch|both]\n  tsn build <file.ts> [--out dir] [--native|--wasm]\n  tsn explain <file.ts>"
    );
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
    if args.len() < 3 {
        usage();
    }
    let cmd = args[1].as_str();
    let file = args[2].clone();
    let flag = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    let source = match std::fs::read_to_string(&file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("tsn: cannot read {file}: {e}");
            return ExitCode::from(1);
        }
    };
    if cmd == "run" && flag("--tier").as_deref() == Some("d0") {
        let outcome = tsn_syntax::parse_source(&source);
        let hard: Vec<&String> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            for e in &hard {
                eprintln!("tsn: {e}");
            }
            return ExitCode::from(1);
        }
        return match tsn_lower_dyn::lower_dyn(&outcome.module) {
            Ok(m) => {
                // Big-stack thread: deep recursion (thousands of
                // frames) works; default-thread VMs stay at the
                // conservative MAX_CALL_DEPTH (Batch DW).
                let (output, result) = tsn_lower_dyn::on_big_stack(&m, |vm| {
                    let mut vm = vm.with_host(Box::new(tsn_host::RealHost::allow_all()));
                    // Value is !Send (Rc interiors): reduce to () here.
                    let r = vm.call("main", &[]).map(|_| ());
                    (vm.output.clone(), r)
                });
                match result {
                    Ok(_) => {
                        for l in &output {
                            println!("{l}");
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("tsn run (d0): {e}");
                        ExitCode::from(1)
                    }
                }
            }
            Err(es) => {
                for e in &es {
                    eprintln!("tsn: {e}");
                }
                ExitCode::from(1)
            }
        };
    }
    if cmd == "run" && flag("--tier").as_deref() == Some("d1") {
        use tsn_cg::Backend as _;
        let outcome = tsn_syntax::parse_source(&source);
        let hard: Vec<&String> = outcome
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            for e in &hard {
                eprintln!("tsn: {e}");
            }
            return ExitCode::from(1);
        }
        // D1 boxed AOT (numeric + string/bool-print slice) via Cranelift:
        // DynModule bytecode -> LIR -> ClifBackend, entry "main".
        let run = (|| -> Result<(), String> {
            let dynm = tsn_lower_dyn::lower_dyn(&outcome.module).map_err(|e| e.join("; "))?;
            let lir = tsn_lower_dyn::d1::lower_dyn_to_lir(&dynm)?;
            let mut c = tsn_cg_clif::ClifBackend.compile(&lir)?;
            c.call("main", &[])?;
            Ok(())
        })();
        return match run {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("tsn run (d1): {e}");
                ExitCode::from(1)
            }
        };
    }
    let started = std::time::Instant::now();
    let pipeline = match compile_source(&source) {
        Ok(p) => p,
        Err(errs) => {
            for e in &errs {
                eprintln!("tsn: {e}");
            }
            return ExitCode::from(1);
        }
    };
    let pipeline = if args.iter().any(|a| a == "--opt") {
        let (lir, stats) = tsn_opt::optimize_module(&pipeline.lir);
        eprintln!(
            "tsn: aegraph opt pure={} nodes={} cse={} rewrites={} insts {}->{}",
            stats.pure_insts,
            stats.nodes_added,
            stats.cse_hits,
            stats.rewrites,
            stats.insts_before,
            stats.insts_after
        );
        tsn_driver::Pipeline { lir, ..pipeline }
    } else {
        pipeline
    };
    match cmd {
        "run" => {
            let tier = flag("--tier").unwrap_or_else(|| "t0".into());
            let res: Result<(), String> = (|| {
                match tier.as_str() {
                    "t0" => {
                        let (_, lines) = tsn_driver::run_t0_with_host(
                            &pipeline,
                            "main",
                            &[],
                            Some(Box::new(tsn_host::RealHost::allow_all())),
                        )?;
                        for l in lines {
                            println!("{l}");
                        }
                        Ok(())
                    }
                    "lir" => {
                        let (_, lines) = tsn_driver::run_lir_ref_with_host(
                            &pipeline,
                            "main",
                            &[],
                            Some(Box::new(tsn_host::RealHost::allow_all())),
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
                        tsn_cg_patch::register_host(
                            "tsn_print_num",
                            tsn_cg_clif::host::tsn_print_num as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_print_bool",
                            tsn_cg_clif::host::tsn_print_bool as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_print_str",
                            tsn_cg_clif::host::tsn_print_str as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_print_obj",
                            tsn_cg_clif::host::tsn_print_obj as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_print_arr",
                            tsn_cg_clif::host::tsn_print_arr as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_alloc_arr",
                            tsn_cg_clif::host::tsn_alloc_arr as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_alloc_obj",
                            tsn_cg_clif::host::tsn_alloc_obj as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_rem_f",
                            tsn_cg_clif::host::tsn_rem_f as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_pow_f",
                            tsn_cg_clif::host::tsn_pow_f as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_typeof_arridx",
                            tsn_cg_clif::host::tsn_typeof_arridx as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_guard_check",
                            tsn_cg_clif::host::tsn_guard_check as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_load_global",
                            tsn_cg_clif::host::tsn_load_global as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_store_global",
                            tsn_cg_clif::host::tsn_store_global as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_json_stringify_shape",
                            tsn_cg_clif::tsn_json_stringify_shape as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_json_parse_shape",
                            tsn_cg_clif::tsn_json_parse_shape as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_json_decode_into_shape",
                            tsn_cg_clif::tsn_json_decode_into_shape as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_print_phibool",
                            tsn_cg_clif::host::tsn_print_phibool as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_concat",
                            tsn_cg_clif::host::tsn_str_concat as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_eq",
                            tsn_cg_clif::host::tsn_str_eq as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_char_at",
                            tsn_cg_clif::host::tsn_str_char_at as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_json_escape_str",
                            tsn_cg_clif::host::tsn_json_escape_str as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_upper",
                            tsn_cg_clif::host::tsn_str_upper as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_lower",
                            tsn_cg_clif::host::tsn_str_lower as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_trim",
                            tsn_cg_clif::host::tsn_str_trim as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_includes",
                            tsn_cg_clif::host::tsn_str_includes as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_str_slice",
                            tsn_cg_clif::host::tsn_str_slice as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_int_to_str",
                            tsn_cg_clif::host::tsn_int_to_str as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_num_to_str",
                            tsn_cg_clif::host::tsn_num_to_str as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_bool_to_str",
                            tsn_cg_clif::host::tsn_bool_to_str as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_math_abs",
                            tsn_cg_clif::host::tsn_math_abs as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_math_floor",
                            tsn_cg_clif::host::tsn_math_floor as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_math_ceil",
                            tsn_cg_clif::host::tsn_math_ceil as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_math_sqrt",
                            tsn_cg_clif::host::tsn_math_sqrt as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_math_min",
                            tsn_cg_clif::host::tsn_math_min as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_math_max",
                            tsn_cg_clif::host::tsn_math_max as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_math_imul",
                            tsn_cg_clif::host::tsn_math_imul as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_now_ms",
                            tsn_cg_clif::host::tsn_now_ms as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_random_f64",
                            tsn_cg_clif::host::tsn_random_f64 as *const () as usize,
                        );
                        tsn_cg_patch::register_host(
                            "tsn_read_file",
                            tsn_cg_clif::host::tsn_read_file as *const () as usize,
                        );
                        let backend = tsn_cg_patch::PatchBackend;
                        let mut c = tsn_cg::Backend::compile(&backend, &pipeline.lir)?;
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
                    eprintln!("tsn run: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "build" => {
            let outdir = flag("--out").unwrap_or_else(|| "tsn-out".into());
            if let Err(e) = std::fs::create_dir_all(&outdir) {
                eprintln!("tsn build: {e}");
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
                    tsn_claims::render_explain(&tsn_claims::explain(
                        &pipeline.tir,
                        &pipeline.placements,
                        &pipeline.resolved.source,
                    )),
                ),
            ];
            for (path, content) in writes {
                if let Err(e) = std::fs::write(&path, content) {
                    eprintln!("tsn build: write {path}: {e}");
                    return ExitCode::from(1);
                }
            }
            let native = args.iter().any(|a| a == "--native");
            let obj_path = format!("{outdir}/{stem}.o");
            // tsn-store no-op fast path (non-native): identical LIR under the
            // same interface hash skips object emit entirely.
            let store =
                tsn_store::Store::open(&std::path::Path::new(&outdir).join(".tsn-store")).ok();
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
                    tsn_cg_clif::emit_object_named(
                        &pipeline.lir,
                        std::path::Path::new(&obj_path),
                        true,
                        Some(("main", "tsn_main")),
                    )
                } else {
                    tsn_cg_clif::emit_object_ex(
                        &pipeline.lir,
                        std::path::Path::new(&obj_path),
                        true,
                    )
                };
                if let Err(e) = emit_res {
                    eprintln!("tsn build: object emit failed: {e}");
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
                        eprintln!("tsn build --native: {e}");
                        return ExitCode::from(1);
                    }
                }
            }
            if args.iter().any(|a| a == "--wasm") {
                match tsn_cg_patch::compile_wasm(&pipeline.lir) {
                    Ok(bytes) => {
                        let path = format!("{outdir}/{stem}.wasm");
                        if let Err(e) = std::fs::write(&path, &bytes) {
                            eprintln!("tsn build --wasm: write {path}: {e}");
                            return ExitCode::from(1);
                        }
                        println!("wasm module: {path} ({} bytes)", bytes.len());
                    }
                    Err(e) => {
                        eprintln!("tsn build --wasm: {e}");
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
                tsn_claims::render_explain(&tsn_claims::explain(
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
            eprintln!("tsn: unknown command {other}");
            usage()
        }
    }
}

/// Link a runnable native binary: object (entry renamed to tsn_main) +
/// C shim + the tsn-cg-clif host rlib built by cargo.
fn find_workspace_root() -> Result<std::path::PathBuf, String> {
    if let Ok(r) = std::env::var("TSN_WORKSPACE_ROOT") {
        return Ok(std::path::PathBuf::from(r));
    }
    // Walk ancestors of the exe and of the cwd looking for the tsn-cg-clif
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
            if anc.join("crates/tsn-cg-clif/Cargo.toml").exists() {
                return Ok(anc.to_path_buf());
            }
        }
    }
    Err("cannot locate workspace root (set TSN_WORKSPACE_ROOT)".into())
}

fn native_link(obj_path: &str, outdir: &str, stem: &str) -> Result<u64, String> {
    let root = find_workspace_root()?;
    // Host runtime as a staticlib via a tiny shim crate in the outdir:
    // native objects only (rlib carries rustc bitcode Apple ld rejects).
    let shim = std::path::Path::new(outdir).join("host-shim");
    std::fs::create_dir_all(shim.join("src")).map_err(|e| e.to_string())?;
    let clif_path = root.join("crates/tsn-cg-clif");
    std::fs::write(
        shim.join("Cargo.toml"),
        format!(
            "[package]\nname = \"tsn-host-shim\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ncrate-type = [\"staticlib\"]\n[dependencies]\ntsn-cg-clif = {{ path = \"{}\" }}\n[profile.release]\nlto = false\n",
            clif_path.display()
        ),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(shim.join("src/lib.rs"), "pub use tsn_cg_clif::host::*;\n")
        .map_err(|e| e.to_string())?;
    let st = std::process::Command::new("cargo")
        .args(["build", "--release"])
        .current_dir(&shim)
        // Pin the shim target dir: an inherited CARGO_TARGET_DIR would
        // move the archive away from the path linked below.
        .env("CARGO_TARGET_DIR", shim.join("target"))
        .status()
        .map_err(|e| format!("cargo build host shim: {e}"))?;
    if !st.success() {
        return Err("cargo build host shim failed".into());
    }
    let archive = shim.join("target/release/libtsn_host_shim.a");
    // Link via rustc (drives the system linker with correct flags).
    let c_path = format!("{outdir}/tsn_main.rs");
    std::fs::write(
        &c_path,
        "unsafe extern \"C\" { fn tsn_main(); }\nfn main() { unsafe { tsn_main() } }\n",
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
