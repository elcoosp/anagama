#!/usr/bin/env python3
"""Reproducible benchmark harness: Anagama release driver vs Node on this host.

Measures whole-process wall time and peak RSS for each workload/target, validates
stdout against the expected value, and writes benchmarks/RESULTS.md plus
benchmarks/results/latest.json.
"""
import argparse
import json
import os
import platform
import shlex
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DRIVER = ROOT / "target" / "release" / "anagama"
TARGET_DIR = ROOT / "target"

WORKLOADS = [
    {
        "name": "startup",
        "file": "benchmarks/workloads/startup.ts",
        "description": "tiny program: process startup + parse/compile + one console.log",
        "expected": "startup 42",
    },
    {
        "name": "fib",
        "file": "benchmarks/workloads/fib.ts",
        "description": "recursive numeric fib(29)",
        "expected": "514229",
    },
    {
        "name": "numeric_loop",
        "file": "benchmarks/workloads/numeric_loop.ts",
        "description": "2,500,000-iteration integer arithmetic loop",
        "expected": "3684375",
    },
    {
        "name": "objects_arrays",
        "file": "benchmarks/workloads/objects_arrays.ts",
        "description": "500,000-iteration object field + numeric array loop",
        "expected": "491875000",
    },
    {
        "name": "closures",
        "file": "benchmarks/workloads/closures.ts",
        "description": "1,000,000 calls through a closure",
        "expected": "6496500",
    },
    {
        "name": "json_parse",
        "file": "benchmarks/workloads/json_parse.ts",
        "description": "20,000 typed JSON.parse calls",
        "expected": "200000",
    },
    {
        "name": "json_roundtrip",
        "file": "benchmarks/workloads/json.ts",
        "description": "50,000 JSON.parse + JSON.stringify roundtrips",
        "expected": "3300000",
    },
    {
        "name": "regex",
        "file": "benchmarks/workloads/regex.ts",
        "description": "50,000 RegExp replace loops",
        "expected": "700000",
    },
    {
        "name": "async_microtasks",
        "file": "benchmarks/workloads/async_microtasks.ts",
        "description": "50,000 awaited Promise.resolve microtasks",
        "expected": "249974993",
    },
]


def sh_output(cmd, cwd=None):
    try:
        p = subprocess.run(cmd, cwd=cwd or ROOT, capture_output=True, text=True, timeout=30)
        return (p.stdout or p.stderr).strip()
    except Exception as e:
        return "unavailable: %s" % e


def build_driver():
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(TARGET_DIR)
    cmd = ["cargo", "build", "--release", "-p", "anagama-driver"]
    p = subprocess.run(cmd, cwd=str(ROOT), env=env, capture_output=True, text=True)
    build = {
        "command": "CARGO_TARGET_DIR=%s %s" % (shlex.quote(str(TARGET_DIR)), shlex.join(cmd)),
        "cwd": str(ROOT),
        "returncode": p.returncode,
        "stdout_tail": p.stdout.strip().splitlines()[-5:],
        "stderr_tail": p.stderr.strip().splitlines()[-5:],
    }
    if p.returncode != 0:
        raise SystemExit("cargo build failed: %s" % (p.stderr.strip()[-2000:],))
    return build


def run_once(cmd, expected, timeout):
    started = time.perf_counter()
    p = subprocess.Popen(
        cmd,
        cwd=str(ROOT),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        errors="replace",
    )
    timer = threading.Timer(timeout, p.kill)
    timer.start()
    try:
        pid, status, ru = os.wait4(p.pid, 0)
    finally:
        timer.cancel()
    wall_ms = (time.perf_counter() - started) * 1000.0
    out = p.stdout.read().strip()
    err = p.stderr.read().strip()
    p.stdout.close()
    p.stderr.close()
    try:
        p.returncode = os.waitstatus_to_exitcode(status)
    except AttributeError:
        p.returncode = status >> 8
    rss_kb = ru.ru_maxrss / 1024.0 if sys.platform == "darwin" else float(ru.ru_maxrss)
    ok = p.returncode == 0 and out == expected
    status_kind = "ok"
    if p.returncode != 0:
        status_kind = "error"
    elif out != expected:
        status_kind = "output_mismatch"
    return {
        "command": cmd,
        "returncode": p.returncode,
        "wall_ms": wall_ms,
        "rss_kb": rss_kb,
        "stdout": out,
        "stderr": err,
        "status": status_kind,
    }


def error_summary(r):
    if r["stderr"]:
        lines = [x for x in r["stderr"].splitlines() if x.strip()]
        if lines:
            return lines[0][:300]
    if r["stdout"]:
        return r["stdout"][:300]
    return "exit code %s" % r["returncode"]


def measure_target(cmd, expected, samples, warmup, timeout):
    for _ in range(warmup):
        r = run_once(cmd, expected, timeout)
        if r["status"] != "ok":
            return {
                "status": r["status"],
                "error": error_summary(r),
                "observed_stdout": r["stdout"],
                "command": cmd,
            }
    runs = []
    for _ in range(samples):
        r = run_once(cmd, expected, timeout)
        if r["status"] != "ok":
            return {
                "status": r["status"],
                "error": error_summary(r),
                "observed_stdout": r["stdout"],
                "command": cmd,
            }
        runs.append(r)
    times = [r["wall_ms"] for r in runs]
    rss = [r["rss_kb"] for r in runs]
    return {
        "status": "ok",
        "command": cmd,
        "samples": len(runs),
        "times_ms": times,
        "median_ms": statistics.median(times),
        "min_ms": min(times),
        "max_ms": max(times),
        "stdev_ms": statistics.stdev(times) if len(times) > 1 else 0.0,
        "median_rss_kb": statistics.median(rss),
        "max_rss_kb": max(rss),
        "stdout": runs[0]["stdout"],
    }


def build_native(out_dir):
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    builds = {}
    for w in WORKLOADS:
        stem = Path(w["file"]).stem
        binary = out_dir / stem
        if binary.exists():
            binary.unlink()
        cmd = [str(DRIVER), "build", w["file"], "--out", str(out_dir), "--native"]
        p = subprocess.run(cmd, cwd=str(ROOT), capture_output=True, text=True)
        builds[w["name"]] = {
            "command": cmd,
            "cwd": str(ROOT),
            "returncode": p.returncode,
            "binary": str(binary),
            "built": p.returncode == 0 and binary.exists(),
            "stdout_tail": p.stdout.strip().splitlines()[-3:],
            "stderr_tail": p.stderr.strip().splitlines()[-3:],
        }
    return builds


def environment():
    info = {
        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "cwd": str(ROOT),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "processor": platform.processor(),
        "uname": " ".join(platform.uname()),
        "node": sh_output(["node", "--version"]),
        "rustc": sh_output(["rustc", "--version"]),
        "cargo": sh_output(["cargo", "--version"]),
        "python": sys.version.split()[0],
        "git_branch": sh_output(["git", "rev-parse", "--abbrev-ref", "HEAD"]),
        "git_commit": sh_output(["git", "rev-parse", "HEAD"]),
        "git_status": sh_output(["git", "status", "--short"]),
        "driver_version": sh_output([str(DRIVER), "--version"]) if DRIVER.exists() else "unavailable",
        "loadavg_before": list(os.getloadavg()),
    }
    if sys.platform == "darwin":
        info["os_version"] = sh_output(["sw_vers", "-productVersion"])
        info["os_build"] = sh_output(["sw_vers", "-buildVersion"])
        info["cpu_brand"] = sh_output(["sysctl", "-n", "machdep.cpu.brand_string"])
        info["cpu_cores"] = sh_output(["sysctl", "-n", "hw.ncpu"])
        info["memory_bytes"] = sh_output(["sysctl", "-n", "hw.memsize"])
    else:
        info["os_version"] = platform.release()
        info["cpu_brand"] = sh_output(["sh", "-c", "grep -m1 'model name' /proc/cpuinfo | cut -d: -f2-"])
        info["cpu_cores"] = sh_output(["nproc"])
        info["memory_bytes"] = sh_output(["sh", "-c", "grep MemTotal /proc/meminfo"])
    return info


def write_results_md(meta, driver_build, native_builds, workload_results, md_path):
    env = meta["environment"]
    samples = meta["args"]["samples"]
    warmup = meta["args"]["warmup"]
    lines = []
    lines.append("# Anagama vs Node benchmark results")
    lines.append("")
    lines.append("Measured %s on this machine by `benchmarks/run.py`." % env["date_utc"])
    lines.append("")
    lines.append("Whole-process wall-clock time is reported (startup + parse/compile + execution),")
    lines.append("including process spawn. Lower is better; ratio is `target median / Node median`.")
    lines.append("")
    lines.append("## Environment")
    lines.append("")
    lines.append("- Host: `%s`" % env["uname"])
    lines.append("- OS: macOS %s (build %s)" % (env.get("os_version", ""), env.get("os_build", "")) if sys.platform == "darwin" else "- OS: %s" % env["os_version"])
    lines.append("- CPU: %s (%s cores)" % (env.get("cpu_brand", ""), env.get("cpu_cores", "")))
    lines.append("- Memory: %s bytes" % env.get("memory_bytes", ""))
    lines.append("- Node: `%s`" % env["node"])
    lines.append("- rustc: `%s`" % env["rustc"])
    lines.append("- cargo: `%s`" % env["cargo"])
    lines.append("- Python: `%s`" % env["python"])
    lines.append("- Driver: `%s`" % env["driver_version"])
    lines.append("- Git: branch `%s`, commit `%s`" % (env["git_branch"], env["git_commit"]))
    if env.get("git_status"):
        lines.append("- Working tree at measurement: dirty (`%s`)" % env["git_status"].replace("\n", "; "))
    else:
        lines.append("- Working tree at measurement: clean")
    lines.append("- Host load average before: `%s`" % ", ".join("%.2f" % x for x in env["loadavg_before"]))
    lines.append("- Host load average after: `%s`" % ", ".join("%.2f" % x for x in meta["loadavg_after"]))
    lines.append("- Working directory: `%s`" % env["cwd"])
    lines.append("")
    lines.append("## Method and exact commands")
    lines.append("")
    lines.append("- Driver build: `%s`" % driver_build["command"])
    lines.append("- Samples: %d measured runs per target, %d warmup run per target; targets are run round-robin to reduce drift." % (samples, warmup))
    lines.append("- Output is validated byte-for-byte (after stripping trailing newline) against the expected checksum; any mismatch or non-zero exit marks the target failed.")
    lines.append("- Peak RSS is the per-child `ru_maxrss` from `wait4`, converted to KiB (macOS reports bytes).")
    lines.append("- Node command: `node benchmarks/workloads/<name>.ts` (no flags).")
    lines.append("- Engine command: `./target/release/anagama run benchmarks/workloads/<name>.ts --tier <t0|d0|d1>`.")
    native_out = meta["args"]["native_out"]
    lines.append("- Native build: `./target/release/anagama build benchmarks/workloads/<name>.ts --out %s --native`; native run: `%s/<name>`." % (native_out, native_out))
    lines.append("- Suite command: `%s`" % meta["invocation"])
    lines.append("")
    lines.append("## Results (median ms; RSS in KiB)")
    lines.append("")
    lines.append("| Workload | Target | Median ms | Min/max ms | Median RSS KiB | Ratio vs Node | Status |")
    lines.append("|---|---|---:|---:|---:|---:|---|")
    for w in WORKLOADS:
        wr = workload_results[w["name"]]
        targets = wr["targets"]
        node_median = None
        if targets.get("node", {}).get("status") == "ok":
            node_median = targets["node"]["median_ms"]
        for tname in ["node", "t0", "d0", "d1", "native"]:
            if tname not in targets:
                continue
            t = targets[tname]
            if t["status"] == "ok":
                ratio = "%0.3fx" % (t["median_ms"] / node_median) if node_median else "n/a"
                lines.append("| %s | %s | %.3f | %.3f / %.3f | %.1f | %s | ok |" % (
                    w["name"], tname, t["median_ms"], t["min_ms"], t["max_ms"], t["median_rss_kb"], ratio))
            else:
                lines.append("| %s | %s | - | - | - | - | %s: %s |" % (
                    w["name"], tname, t["status"], t.get("error", "").replace("|", "/")))
    lines.append("")
    lines.append("## Native AOT builds")
    lines.append("")
    for w in WORKLOADS:
        b = native_builds[w["name"]]
        if b["built"]:
            lines.append("- `%s`: built (`%s`)" % (w["name"], b["binary"]))
        else:
            msg = (b["stderr_tail"] or b["stdout_tail"] or ["build failed"])[-1]
            lines.append("- `%s`: NOT built: %s" % (w["name"], msg.replace("|", "/")))
    lines.append("")
    lines.append("## Wins and losses vs Node")
    lines.append("")
    wins = []
    losses = []
    unsupported = []
    for w in WORKLOADS:
        targets = workload_results[w["name"]]["targets"]
        node_median = targets.get("node", {}).get("median_ms")
        if node_median is None:
            unsupported.append("- `%s`: Node baseline unavailable or failed validation" % w["name"])
            continue
        for tname in ["t0", "d0", "d1", "native"]:
            t = targets.get(tname)
            if not t:
                continue
            if t["status"] == "ok":
                entry = "- `%s` / `%s`: %.3f ms vs Node %.3f ms (%.3fx)" % (
                    w["name"], tname, t["median_ms"], node_median, t["median_ms"] / node_median)
                if t["median_ms"] < node_median:
                    wins.append(entry)
                else:
                    losses.append(entry)
            else:
                unsupported.append("- `%s` / `%s`: %s — %s" % (w["name"], tname, t["status"], t.get("error", "")))
    if wins:
        lines.append("### Faster than Node")
        lines.extend(wins)
    else:
        lines.append("### Faster than Node")
        lines.append("- none")
    lines.append("")
    if losses:
        lines.append("### Slower than Node")
        lines.extend(losses)
    else:
        lines.append("### Slower than Node")
        lines.append("- none")
    lines.append("")
    lines.append("### Unsupported or invalid")
    if unsupported:
        lines.extend(unsupported)
    else:
        lines.append("- none")
    lines.append("")
    lines.append("## Coverage gaps and caveats")
    lines.append("")
    lines.append("- Measurements are whole-process: they include Node startup for every Node sample and driver startup/parse/compile for every engine sample. The tiny `startup` workload isolates startup+compile+run; larger workloads amortize it.")
    lines.append("- Only stdout checksums are validated; allocation volume and GC behavior are not instrumented (only peak RSS is captured).")
    lines.append("- The engine supports different tiers per workload; every failed tier is listed above, not silently skipped. In particular T0 rejects regex literals, async functions, and JSON.stringify, while D1 rejects JSON.parse and async functions.")
    lines.append("- Native AOT is available only for the workloads whose sealed build succeeds; failed builds and output mismatches are listed above.")
    lines.append("- D0 has an execution-step fuel limit; the numeric loop is capped at 2,500,000 iterations so D0 completes. A 5,000,000-iteration variant was observed to fail with `D0 step limit exceeded (fuel)` and is not used in the table.")
    lines.append("- Host load average during the run: %s before, %s after; other processes were active on this shared machine, so absolute times are noisy." % (", ".join("%.2f" % x for x in env["loadavg_before"]), ", ".join("%.2f" % x for x in meta["loadavg_after"])))
    d1_rss = [r["targets"]["d1"].get("max_rss_kb", 0) for r in workload_results.values()
              if r["targets"].get("d1", {}).get("status") == "ok"]
    if d1_rss and max(d1_rss) > 512 * 1024:
        lines.append("- The engine's D1 tier showed elevated peak RSS in this run (see the RSS column); D1 frame freeing is exercised by `d1_function_frames_are_exact_and_freed`.")
    else:
        lines.append("- D1 peak RSS stayed bounded in this run after the per-call frame-free fix.")
    lines.append("- Single host, single run. Timings include current host load and noise; medians are shown with min/max and RSS.")
    lines.append("")
    md_path.write_text("\n".join(lines) + "\n")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--warmup", type=int, default=1)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument("--no-build", action="store_true")
    parser.add_argument("--no-native", action="store_true")
    parser.add_argument("--native-out", default=str(Path(tempfile.gettempdir()) / "anagama-bench-native"))
    parser.add_argument("--out-json", default="benchmarks/results/latest.json")
    parser.add_argument("--out-md", default="benchmarks/RESULTS.md")
    args = parser.parse_args()

    os.chdir(str(ROOT))
    if not args.no_build:
        driver_build = build_driver()
    else:
        driver_build = {"command": "skipped (--no-build)", "cwd": str(ROOT), "returncode": 0}
    if not DRIVER.exists():
        raise SystemExit("missing driver %s; run without --no-build" % DRIVER)

    env = environment()
    native_builds = {}
    if not args.no_native:
        native_builds = build_native(args.native_out)
    else:
        for w in WORKLOADS:
            native_builds[w["name"]] = {"built": False, "stderr_tail": ["skipped (--no-native)"], "stdout_tail": [], "binary": "", "command": [], "returncode": None}

    workload_results = {}
    for w in WORKLOADS:
        target_cmds = {
            "node": ["node", w["file"]],
            "t0": ["./target/release/anagama", "run", w["file"], "--tier", "t0"],
            "d0": ["./target/release/anagama", "run", w["file"], "--tier", "d0"],
            "d1": ["./target/release/anagama", "run", w["file"], "--tier", "d1"],
        }
        if native_builds[w["name"]]["built"]:
            target_cmds["native"] = [native_builds[w["name"]]["binary"]]
        wr = {"targets": {}}
        active = {}
        for tname, cmd in target_cmds.items():
            if args.warmup > 0:
                r = run_once(cmd, w["expected"], args.timeout)
                if r["status"] != "ok":
                    wr["targets"][tname] = {
                        "status": r["status"],
                        "error": error_summary(r),
                        "observed_stdout": r["stdout"],
                        "command": cmd,
                    }
                    continue
            active[tname] = cmd
        # Round-robin sampling so no target always runs at the same point in time.
        for _ in range(args.samples):
            for tname in list(active):
                cmd = active[tname]
                r = run_once(cmd, w["expected"], args.timeout)
                if r["status"] != "ok":
                    wr["targets"][tname] = {
                        "status": r["status"],
                        "error": error_summary(r),
                        "observed_stdout": r["stdout"],
                        "command": cmd,
                    }
                    del active[tname]
                    continue
                wr["targets"].setdefault(tname, {"status": "ok", "command": cmd, "runs": []})
                wr["targets"][tname]["runs"].append(r)
        for tname, t in list(wr["targets"].items()):
            if t.get("status") == "ok" and "runs" in t:
                runs = t.pop("runs")
                times = [x["wall_ms"] for x in runs]
                rss = [x["rss_kb"] for x in runs]
                t.update({
                    "samples": len(runs),
                    "times_ms": times,
                    "median_ms": statistics.median(times),
                    "min_ms": min(times),
                    "max_ms": max(times),
                    "stdev_ms": statistics.stdev(times) if len(times) > 1 else 0.0,
                    "median_rss_kb": statistics.median(rss),
                    "max_rss_kb": max(rss),
                    "stdout": runs[0]["stdout"],
                })
        workload_results[w["name"]] = wr

    meta = {
        "environment": env,
        "args": vars(args),
        "invocation": "python3 benchmarks/run.py --samples %d --warmup %d%s%s%s%s" % (
            args.samples,
            args.warmup,
            " --no-build" if args.no_build else "",
            " --no-native" if args.no_native else "",
            (" --native-out %s" % args.native_out) if args.native_out else "",
            (" --out-md %s --out-json %s" % (args.out_md, args.out_json)),
        ),
        "driver_build": driver_build,
        "native_builds": native_builds,
        "loadavg_after": list(os.getloadavg()),
        "workloads": workload_results,
    }
    meta["environment"]["loadavg_after"] = meta["loadavg_after"]
    out_json = ROOT / args.out_json
    out_md = ROOT / args.out_md
    out_json.parent.mkdir(parents=True, exist_ok=True)
    out_json.write_text(json.dumps(meta, indent=2) + "\n")
    write_results_md(meta, driver_build, native_builds, workload_results, out_md)
    def display(path):
        try:
            return str(path.relative_to(ROOT))
        except ValueError:
            return str(path)

    print("wrote %s" % display(out_json))
    print("wrote %s" % display(out_md))


if __name__ == "__main__":
    main()
