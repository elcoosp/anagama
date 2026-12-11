use std::process::ExitCode;
use tsn_driver::{compile_clif, compile_source, run_lir_ref, run_t0};

fn usage() -> ! {
    eprintln!(
        "usage:\n  tsn run <file.ts> [--tier t0|lir|clif|both]\n  tsn build <file.ts> [--out dir]\n  tsn explain <file.ts>"
    );
    std::process::exit(2)
}

fn main() -> ExitCode {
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
                let mut vm = tsn_lower_dyn::DynVm::new(&m);
                match vm.call("main", &[]) {
                    Ok(_) => {
                        for l in &vm.output {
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
                        let (_, lines) = run_t0(&pipeline, "main", &[])?;
                        for l in lines {
                            println!("{l}");
                        }
                        Ok(())
                    }
                    "lir" => {
                        let (_, lines) = run_lir_ref(&pipeline, "main", &[])?;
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
            match tsn_cg_clif::emit_object(
                &pipeline.lir,
                std::path::Path::new(&format!("{outdir}/{stem}.o")),
            ) {
                Ok(()) => {}
                Err(e) => {
                    eprintln!("tsn build: object emit failed: {e}");
                    return ExitCode::from(1);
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
