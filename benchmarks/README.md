# Benchmarks

Reproducible Anagama-vs-Node benchmark suite.

- `workloads/*.ts`: deterministic workloads (startup, fib, numeric loop, objects/arrays, closures, JSON parse/roundtrip, regex, async microtasks).
- `run.py`: builds the release driver, builds native AOT binaries where the sealed backend supports them, measures whole-process wall time and peak RSS, validates stdout, and rewrites `RESULTS.md` + `results/latest.json`.
- `RESULTS.md`: the committed report for the last run, including environment, exact commands, per-target medians, wins/losses, failures, and coverage gaps.

Run from the repository root:

```bash
python3 benchmarks/run.py --samples 5 --warmup 1
```

Use `--no-native` to skip AOT builds, `--no-build` to reuse an existing release driver, and `--native-out <dir>` to choose a native build directory outside the Cargo workspace. The native build needs `cargo`/`rustc` and registry access the first time; the host shim is cached in the chosen directory.
