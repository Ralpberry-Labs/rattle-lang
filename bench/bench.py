#!/usr/bin/env python3
"""Build every benchmark in Rattle, C and Rust, check that all three print the
same answer, and report the best wall-clock time of several runs.

Usage: python3 bench/bench.py [--runs N] [--only NAME]
"""
import argparse
import os
import platform
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
BIN = os.path.join(HERE, "bin")
NAMES = ["fib", "sieve", "nbody", "mandelbrot", "spectral", "collatz"]
NATIVE = "-mcpu=native" if platform.machine() in ("arm64", "aarch64") else "-march=native"


def sh(cmd, **kw):
    r = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if r.returncode != 0:
        sys.exit(f"command failed: {' '.join(cmd)}\n{r.stderr}")
    return r.stdout


def find(*names):
    for n in names:
        p = shutil.which(n)
        if p:
            return p
    return None


def build(name, rattle, cc, rustc):
    out = {}
    exe = os.path.join(BIN, f"{name}_rattle")
    sh([rattle, "build", os.path.join(HERE, "rattle", f"{name}.rt"), "-o", exe])
    out["Rattle"] = exe
    if cc:
        exe = os.path.join(BIN, f"{name}_c")
        sh([cc, "-O3", NATIVE, os.path.join(HERE, "c", f"{name}.c"), "-o", exe, "-lm"])
        out["C (clang -O3)"] = exe
    if rustc:
        exe = os.path.join(BIN, f"{name}_rust")
        sh([rustc, "-C", "opt-level=3", "-C", "target-cpu=native", "-C", "codegen-units=1",
            "-C", f"linker={cc}", os.path.join(HERE, "rust", f"{name}.rs"), "-o", exe])
        out["Rust (-O3)"] = exe
    return out


def time_once(exe):
    t0 = time.perf_counter()
    r = subprocess.run([exe], capture_output=True, text=True)
    dt = time.perf_counter() - t0
    if r.returncode != 0:
        sys.exit(f"{exe} failed:\n{r.stderr}")
    return dt, r.stdout


def best_times(exes, runs):
    """Round-robin the languages so they all see the same machine conditions."""
    times = {k: None for k in exes}
    outputs = {}
    for _ in range(runs):
        for lang, exe in exes.items():
            dt, outputs[lang] = time_once(exe)
            times[lang] = dt if times[lang] is None else min(times[lang], dt)
    return times, outputs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=7)
    ap.add_argument("--only")
    args = ap.parse_args()

    os.makedirs(BIN, exist_ok=True)
    rattle = os.path.join(ROOT, "target", "release", "rattle")
    if not os.path.exists(rattle):
        sys.exit("build the compiler first: cargo build --release")
    cc = find("clang", "gcc")
    rustc = find("rustc")
    os.environ.setdefault("RATTLE_CC", cc or "cc")

    names = [args.only] if args.only else NAMES
    rows = []
    for name in names:
        exes = build(name, rattle, cc, rustc)
        times, outputs = best_times(exes, args.runs)
        ref = outputs["Rattle"]
        for lang, o in outputs.items():
            if o != ref:
                sys.exit(f"{name}: {lang} printed {o!r}, Rattle printed {ref!r}")
        rows.append((name, times))
        print(f"{name:12s} " + "  ".join(f"{k}: {v:.3f}s" for k, v in times.items()), file=sys.stderr)

    langs = list(rows[0][1].keys())
    print()
    print(f"Best of {args.runs} runs on {platform.machine()} / {platform.system()}, every program prints the same result.")
    print()
    print("| Benchmark | " + " | ".join(langs) + " | Rattle vs C |")
    print("|---|" + "---:|" * len(langs) + "---:|")
    for name, t in rows:
        cells = " | ".join(f"{t[l]:.3f} s" for l in langs)
        ratio = t["Rattle"] / t[langs[1]] if len(langs) > 1 else 1.0
        print(f"| {name} | {cells} | {ratio:.2f}x |")


if __name__ == "__main__":
    main()
