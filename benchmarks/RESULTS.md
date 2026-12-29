# Anagama vs Node benchmark results

Measured 2026-12-29T02:00:24Z on this machine by `benchmarks/run.py`.

Whole-process wall-clock time is reported (startup + parse/compile + execution),
including process spawn. Lower is better; ratio is `target median / Node median`.

## Environment

- Host: `Darwin Mac-mini-2.local 25.6.0 Darwin Kernel Version 25.6.0: Fri Jul 31 19:11:03 PDT 2026; root:xnu-12377.161.14~5/RELEASE_ARM64_T8132 arm64 arm`
- OS: macOS 26.6.2 (build 25G83)
- CPU: Apple M4 (10 cores)
- Memory: 34359738368 bytes
- Node: `v26.15.0`
- rustc: `rustc 1.100.1 (20ddd0171 2026-11-25)`
- cargo: `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- Python: `3.9.6`
- Driver: `anagama 0.1.0`
- Git: branch `particle/benchmark-harness`, commit `cac526a2213192095fe74c431deabbc7261dbacf`
- Working tree at measurement: dirty (`?? benchmarks/`)
- Host load average before: `8.90, 11.37, 13.69`
- Host load average after: `13.31, 12.26, 13.75`
- Working directory: `/Users/adm/.capy/work/anagama-particle-benchmark-harness`

## Method and exact commands

- Driver build: `CARGO_TARGET_DIR=/Users/adm/.capy/work/anagama-particle-benchmark-harness/target cargo build --release -p anagama-driver`
- Samples: 5 measured runs per target, 1 warmup run per target; targets are run round-robin to reduce drift.
- Output is validated byte-for-byte (after stripping trailing newline) against the expected checksum; any mismatch or non-zero exit marks the target failed.
- Peak RSS is the per-child `ru_maxrss` from `wait4`, converted to KiB (macOS reports bytes).
- Node command: `node benchmarks/workloads/<name>.ts` (no flags).
- Engine command: `./target/release/anagama run benchmarks/workloads/<name>.ts --tier <t0|d0|d1>`.
- Native build: `./target/release/anagama build benchmarks/workloads/<name>.ts --out /var/folders/qp/g5sz59qd7pd7dd9ghwn91h7r0000gn/T/anagama-bench-native --native`; native run: `/var/folders/qp/g5sz59qd7pd7dd9ghwn91h7r0000gn/T/anagama-bench-native/<name>`.
- Suite command: `python3 benchmarks/run.py --samples 5 --warmup 1`

## Results (median ms; RSS in KiB)

| Workload | Target | Median ms | Min/max ms | Median RSS KiB | Ratio vs Node | Status |
|---|---|---:|---:|---:|---:|---|
| startup | node | 59.863 | 53.889 / 67.832 | 52896.0 | 1.000x | ok |
| startup | t0 | 97.632 | 69.502 / 118.271 | 50384.0 | 1.631x | ok |
| startup | d0 | 4.767 | 3.353 / 5.110 | 4496.0 | 0.080x | ok |
| startup | d1 | 4.163 | 2.832 / 4.908 | 5552.0 | 0.070x | ok |
| startup | native | - | - | - | - | output_mismatch: startup42 |
| fib | node | 95.807 | 57.169 / 103.867 | 58256.0 | 1.000x | ok |
| fib | t0 | 1485.868 | 1197.244 / 1843.936 | 50192.0 | 15.509x | ok |
| fib | d0 | 1214.804 | 980.849 / 1493.390 | 5312.0 | 12.680x | ok |
| fib | d1 | 1713.698 | 1566.587 / 2020.672 | 13517072.0 | 17.887x | ok |
| fib | native | 8.541 | 7.655 / 14.609 | 1552.0 | 0.089x | ok |
| numeric_loop | node | 77.487 | 59.549 / 109.151 | 58480.0 | 1.000x | ok |
| numeric_loop | t0 | 485.220 | 450.029 / 717.773 | 50320.0 | 6.262x | ok |
| numeric_loop | d0 | 1442.665 | 775.617 / 1745.182 | 4976.0 | 18.618x | ok |
| numeric_loop | d1 | 36.675 | 25.510 / 42.267 | 6720.0 | 0.473x | ok |
| numeric_loop | native | 45.001 | 43.092 / 55.127 | 1552.0 | 0.581x | ok |
| objects_arrays | node | 54.143 | 46.187 / 73.076 | 58816.0 | 1.000x | ok |
| objects_arrays | t0 | 380.781 | 363.263 / 439.778 | 51632.0 | 7.033x | ok |
| objects_arrays | d0 | 1612.328 | 1493.154 / 2080.040 | 5248.0 | 29.779x | ok |
| objects_arrays | d1 | 31.637 | 29.735 / 56.298 | 7552.0 | 0.584x | ok |
| objects_arrays | native | 35.600 | 34.687 / 52.984 | 1552.0 | 0.658x | ok |
| closures | node | 55.970 | 51.942 / 99.499 | 58608.0 | 1.000x | ok |
| closures | t0 | 674.335 | 632.232 / 857.298 | 50352.0 | 12.048x | ok |
| closures | d0 | 1114.089 | 958.786 / 2091.426 | 5168.0 | 19.905x | ok |
| closures | d1 | 992.594 | 750.180 / 1395.492 | 10715648.0 | 17.734x | ok |
| json_parse | node | 58.677 | 52.579 / 65.736 | 60272.0 | 1.000x | ok |
| json_parse | t0 | 126.202 | 118.603 / 138.031 | 51200.0 | 2.151x | ok |
| json_parse | d0 | 76.053 | 73.846 / 85.079 | 5440.0 | 1.296x | ok |
| json_parse | d1 | - | - | - | - | error: anagama run (d1): D1 v0: JSON.parse arg kind Num unsupported in parseSum |
| json_roundtrip | node | 87.765 | 69.846 / 150.486 | 61040.0 | 1.000x | ok |
| json_roundtrip | t0 | - | - | - | - | error: anagama: roundtrip: unknown identifier JSON |
| json_roundtrip | d0 | 621.579 | 520.275 / 907.788 | 6032.0 | 7.082x | ok |
| json_roundtrip | d1 | - | - | - | - | error: anagama run (d1): D1 v0 unsupported bytecode in roundtrip: JsonParse { has_reviver: false } |
| regex | node | 69.850 | 61.230 / 89.452 | 60112.0 | 1.000x | ok |
| regex | t0 | - | - | - | - | error: anagama: main: regex literals unsupported in sealed tier (D0 only, Batch FT) |
| regex | d0 | 1596.133 | 1424.547 / 1733.426 | 6432.0 | 22.851x | ok |
| regex | d1 | 1596.734 | 1520.853 / 1686.587 | 9280.0 | 22.860x | ok |
| async_microtasks | node | 62.991 | 52.823 / 72.353 | 60304.0 | 1.000x | ok |
| async_microtasks | t0 | - | - | - | - | error: anagama: compute: unknown identifier __anagama_tdz__ |
| async_microtasks | d0 | 273.882 | 259.897 / 316.585 | 65344.0 | 4.348x | ok |
| async_microtasks | d1 | - | - | - | - | error: anagama run (d1): D1 v0 unsupported bytecode in compute: ConstTdz |

## Native AOT builds

- `startup`: built (`/var/folders/qp/g5sz59qd7pd7dd9ghwn91h7r0000gn/T/anagama-bench-native/startup`)
- `fib`: built (`/var/folders/qp/g5sz59qd7pd7dd9ghwn91h7r0000gn/T/anagama-bench-native/fib`)
- `numeric_loop`: built (`/var/folders/qp/g5sz59qd7pd7dd9ghwn91h7r0000gn/T/anagama-bench-native/numeric_loop`)
- `objects_arrays`: built (`/var/folders/qp/g5sz59qd7pd7dd9ghwn91h7r0000gn/T/anagama-bench-native/objects_arrays`)
- `closures`: NOT built: anagama: run: function values are T0-only (run --tier t0; D0 for dynamic tiers)
- `json_parse`: NOT built: anagama build --native: rustc link failed
- `json_roundtrip`: NOT built: anagama: roundtrip: unknown identifier JSON
- `regex`: NOT built: anagama: main: regex literals unsupported in sealed tier (D0 only, Batch FT)
- `async_microtasks`: NOT built: anagama: compute: unknown identifier __anagama_tdz__

## Wins and losses vs Node

### Faster than Node
- `startup` / `d0`: 4.767 ms vs Node 59.863 ms (0.080x)
- `startup` / `d1`: 4.163 ms vs Node 59.863 ms (0.070x)
- `fib` / `native`: 8.541 ms vs Node 95.807 ms (0.089x)
- `numeric_loop` / `d1`: 36.675 ms vs Node 77.487 ms (0.473x)
- `numeric_loop` / `native`: 45.001 ms vs Node 77.487 ms (0.581x)
- `objects_arrays` / `d1`: 31.637 ms vs Node 54.143 ms (0.584x)
- `objects_arrays` / `native`: 35.600 ms vs Node 54.143 ms (0.658x)

### Slower than Node
- `startup` / `t0`: 97.632 ms vs Node 59.863 ms (1.631x)
- `fib` / `t0`: 1485.868 ms vs Node 95.807 ms (15.509x)
- `fib` / `d0`: 1214.804 ms vs Node 95.807 ms (12.680x)
- `fib` / `d1`: 1713.698 ms vs Node 95.807 ms (17.887x)
- `numeric_loop` / `t0`: 485.220 ms vs Node 77.487 ms (6.262x)
- `numeric_loop` / `d0`: 1442.665 ms vs Node 77.487 ms (18.618x)
- `objects_arrays` / `t0`: 380.781 ms vs Node 54.143 ms (7.033x)
- `objects_arrays` / `d0`: 1612.328 ms vs Node 54.143 ms (29.779x)
- `closures` / `t0`: 674.335 ms vs Node 55.970 ms (12.048x)
- `closures` / `d0`: 1114.089 ms vs Node 55.970 ms (19.905x)
- `closures` / `d1`: 992.594 ms vs Node 55.970 ms (17.734x)
- `json_parse` / `t0`: 126.202 ms vs Node 58.677 ms (2.151x)
- `json_parse` / `d0`: 76.053 ms vs Node 58.677 ms (1.296x)
- `json_roundtrip` / `d0`: 621.579 ms vs Node 87.765 ms (7.082x)
- `regex` / `d0`: 1596.133 ms vs Node 69.850 ms (22.851x)
- `regex` / `d1`: 1596.734 ms vs Node 69.850 ms (22.860x)
- `async_microtasks` / `d0`: 273.882 ms vs Node 62.991 ms (4.348x)

### Unsupported or invalid
- `startup` / `native`: output_mismatch — startup42
- `json_parse` / `d1`: error — anagama run (d1): D1 v0: JSON.parse arg kind Num unsupported in parseSum
- `json_roundtrip` / `t0`: error — anagama: roundtrip: unknown identifier JSON
- `json_roundtrip` / `d1`: error — anagama run (d1): D1 v0 unsupported bytecode in roundtrip: JsonParse { has_reviver: false }
- `regex` / `t0`: error — anagama: main: regex literals unsupported in sealed tier (D0 only, Batch FT)
- `async_microtasks` / `t0`: error — anagama: compute: unknown identifier __anagama_tdz__
- `async_microtasks` / `d1`: error — anagama run (d1): D1 v0 unsupported bytecode in compute: ConstTdz

## Coverage gaps and caveats

- Measurements are whole-process: they include Node startup for every Node sample and driver startup/parse/compile for every engine sample. The tiny `startup` workload isolates startup+compile+run; larger workloads amortize it.
- Only stdout checksums are validated; allocation volume and GC behavior are not instrumented (only peak RSS is captured).
- The engine supports different tiers per workload; every failed tier is listed above, not silently skipped. In particular T0 rejects regex literals, async functions, and JSON.stringify, while D1 rejects JSON.parse and async functions.
- Native AOT is available only for the workloads whose sealed build succeeds; failed builds and output mismatches are listed above.
- D0 has an execution-step fuel limit; the numeric loop is capped at 2,500,000 iterations so D0 completes. A 5,000,000-iteration variant was observed to fail with `D0 step limit exceeded (fuel)` and is not used in the table.
- Host load average during the run: 8.90, 11.37, 13.69 before, 13.31, 12.26, 13.75 after; other processes were active on this shared machine, so absolute times are noisy.
- The engine's D1 tier showed multi-gigabyte peak RSS on `fib` and `closures` (see the RSS column), while Node stayed near 60 MiB; the huge RSS reflects the engine's per-run allocation behavior.
- Single host, single run. Timings include current host load and noise; medians are shown with min/max and RSS.

