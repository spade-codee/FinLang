#!/usr/bin/env python3
"""Compare FinLang with plain Python and NumPy on the same machine.

    cargo build --release
    cargo bench --bench portfolio_bench
    pip install numpy scipy        # optional; skipped if missing
    python3 benches/compare_python.py

FinLang times are the Criterion medians from the `cargo bench` run. Python
times are the median of several `timeit` repeats. Every implementation must
produce the same number before anything is timed.

The Python code shares d1, d2 and the discount factor between the price and
the Greeks, as a careful author would. FinLang recomputes them in each stdlib
call, so this favours Python.
"""

import json
import math
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
import timeit
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REPEATS = 15
SQRT_2 = math.sqrt(2.0)
SQRT_2PI = math.sqrt(2.0 * math.pi)

# Spot, strike, vol, rate, expiry: the inputs of examples/option_pricing.fin.
OPTION = (105.0, 100.0, 0.20, 0.05, 0.5)


# ── Plain Python ─────────────────────────────────────────────────────────────


def cdf(x):
    return 0.5 * (1.0 + math.erf(x / SQRT_2))


def py_call(s, k, v, r, t):
    sd = v * math.sqrt(t)
    d1 = (math.log(s / k) + (r + 0.5 * v * v) * t) / sd
    return s * cdf(d1) - k * math.exp(-r * t) * cdf(d1 - sd)


def py_put(s, k, v, r, t):
    sd = v * math.sqrt(t)
    d1 = (math.log(s / k) + (r + 0.5 * v * v) * t) / sd
    return k * math.exp(-r * t) * cdf(sd - d1) - s * cdf(-d1)


def py_call_greeks(s, k, v, r, t):
    root = math.sqrt(t)
    sd = v * root
    d1 = (math.log(s / k) + (r + 0.5 * v * v) * t) / sd
    delta = cdf(d1)
    pdf = math.exp(-0.5 * d1 * d1) / SQRT_2PI
    price = s * delta - k * math.exp(-r * t) * cdf(d1 - sd)
    return price, delta, pdf / (s * sd), s * pdf * root


def py_book(s, v, r):
    return 10 * py_call(s, 105.0, v, r, 0.5) - 5 * py_put(s, 95.0, v, r, 0.5) - 4 * s


# ── NumPy ────────────────────────────────────────────────────────────────────

try:
    import numpy as np
    from scipy.special import ndtr
except ImportError:
    np = None


def np_call(s, k, v, r, t):
    sd = v * np.sqrt(t)
    d1 = (np.log(s / k) + (r + 0.5 * v * v) * t) / sd
    return s * ndtr(d1) - k * np.exp(-r * t) * ndtr(d1 - sd)


def np_put(s, k, v, r, t):
    sd = v * np.sqrt(t)
    d1 = (np.log(s / k) + (r + 0.5 * v * v) * t) / sd
    return k * np.exp(-r * t) * ndtr(sd - d1) - s * ndtr(-d1)


def np_call_greeks(s, k, v, r, t):
    root = np.sqrt(t)
    sd = v * root
    d1 = (np.log(s / k) + (r + 0.5 * v * v) * t) / sd
    delta = ndtr(d1)
    pdf = np.exp(-0.5 * d1 * d1) / SQRT_2PI
    price = s * delta - k * np.exp(-r * t) * ndtr(d1 - sd)
    return price, delta, pdf / (s * sd), s * pdf * root


def np_book(s, v, r):
    return 10 * np_call(s, 105.0, v, r, 0.5) - 5 * np_put(s, 95.0, v, r, 0.5) - 4 * s


# ── Timing ───────────────────────────────────────────────────────────────────


def time_ns(func, *args):
    """Median nanoseconds per call."""
    timer = timeit.Timer(lambda: func(*args))
    number, _ = timer.autorange()
    # The lambda adds a call of its own; measure and remove it.
    empty = timeit.Timer(lambda: None)
    overhead = min(empty.repeat(REPEATS, number)) / number
    per_call = statistics.median(timer.repeat(REPEATS, number)) / number
    return (per_call - overhead) * 1e9


def finlang_ns(name):
    path = ROOT / "target" / "criterion" / name / "new" / "estimates.json"
    if not path.exists():
        sys.exit(f"missing {path}\nrun `cargo bench --bench portfolio_bench` first")
    return json.loads(path.read_text())["median"]["point_estimate"]


def finlang_binary():
    suffix = ".exe" if os.name == "nt" else ""
    path = ROOT / "target" / "release" / f"finlang{suffix}"
    if not path.exists():
        sys.exit(f"missing {path}\nrun `cargo build --release` first")
    return str(path)


def finlang_value(source):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "program.fin"
        path.write_text(source)
        out = subprocess.run(
            [finlang_binary(), "--quiet", "run", str(path)],
            check=True, capture_output=True, text=True,
        )
    return float(out.stdout)


def process_ms(command):
    """Median wall time of a whole process, in milliseconds."""
    times = []
    for _ in range(REPEATS + 1):
        start = time.perf_counter()
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
        times.append((time.perf_counter() - start) * 1e3)
    return statistics.median(times[1:])  # the first run warms the file cache


def check(name, *values):
    if max(values) - min(values) > 1e-9:
        sys.exit(f"{name}: implementations disagree: {values}")


def show(ns):
    return f"{ns:,.0f} ns" if ns < 10_000 else f"{ns / 1000:,.0f} µs"


def table(header, rows):
    print("| " + " | ".join(header) + " |")
    print("|" + "---|" * len(header))
    for row in rows:
        print("| " + " | ".join(row) + " |")
    print()


def main():
    option_src = (ROOT / "examples" / "option_pricing.fin").read_text(encoding="utf-8")
    book_src = (ROOT / "examples" / "option_book.fin").read_text(encoding="utf-8")
    book_args = (100.0, 0.20, 0.05)

    option = [finlang_value(option_src), py_call(*OPTION), py_call_greeks(*OPTION)[0]]
    book = [finlang_value(book_src), py_book(*book_args)]
    if np:
        option += [float(np_call(*OPTION)), float(np_call_greeks(*OPTION)[0])]
        book.append(float(np_book(*book_args)))
    check("option", *option)
    check("book", *book)

    numpy_version = f", NumPy {np.__version__}" if np else ""
    print(f"{platform.system()} {platform.machine()}, "
          f"Python {platform.python_version()}{numpy_version}\n")

    print("One evaluation, inputs unchanged (FinLang already compiled)\n")
    rows = []
    for label, bench, py, npy, args in [
        ("Call price", "call_price", py_call, np_call, OPTION),
        ("Call price + 3 Greeks", "option_pricing", py_call_greeks, np_call_greeks, OPTION),
        ("Three-leg book value", "book_value", py_book, np_book, book_args),
    ]:
        fin = finlang_ns(f"jit_run/{bench}")
        plain = time_ns(py, *args)
        row = [label, show(fin), f"{show(plain)} ({plain / fin:.0f}×)"]
        if np:
            scalar = time_ns(npy, *args)
            row.append(f"{show(scalar)} ({scalar / fin:.0f}×)")
        rows.append(row)
    header = ["Work", "FinLang", "Python"] + (["NumPy, one at a time"] if np else [])
    table(header, rows)

    print("Call price with new inputs every time\n")
    rows = [
        ["FinLang (recompiles)", show(finlang_ns("full_compile/call_price"))],
        ["Python", show(time_ns(py_call, *OPTION))],
    ]
    if np:
        for n in (1_000, 100_000):
            spots = np.linspace(80.0, 120.0, n)
            per_option = time_ns(np_call, spots, *OPTION[1:]) / n
            rows.append([f"NumPy, batch of {n:,}", show(per_option)])
    table(["Method", "Per option"], rows)

    print("Whole process: start, price one call, print, exit\n")
    code = "import math\n" \
        "c=lambda x:0.5*(1+math.erf(x/math.sqrt(2)))\n" \
        "s,k,v,r,t=105.0,100.0,0.2,0.05,0.5\n" \
        "q=v*math.sqrt(t);d=(math.log(s/k)+(r+v*v/2)*t)/q\n" \
        "print(s*c(d)-k*math.exp(-r*t)*c(d-q))\n"
    rows = [
        ["`finlang run`", f"{process_ms([finlang_binary(), 'run', str(ROOT / 'examples' / 'option_pricing.fin')]):.1f} ms"],
        ["`python3`", f"{process_ms([sys.executable, '-c', code]):.1f} ms"],
    ]
    if np:
        with_np = "import numpy\nfrom scipy.special import ndtr\n" + code
        rows.append(["`python3` importing NumPy and SciPy", f"{process_ms([sys.executable, '-c', with_np]):.0f} ms"])
    table(["Command", "Time"], rows)


if __name__ == "__main__":
    main()
