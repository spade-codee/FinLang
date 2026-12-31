# FinLang benchmarks

Throughput measurements for the FinLang JIT, compared against a hand-written
safe-Rust baseline that calls the same `finlang-stdlib` primitives directly,
and against Python and NumPy.

## Running

```sh
# Full Criterion run (warm-up 3 s, measurement 5 s, 100 samples per bench).
cargo bench --bench portfolio_bench

# Fast smoke run (used by CI / quick local iteration).
cargo bench --bench portfolio_bench -- \
    --warm-up-time 1 --measurement-time 2 --sample-size 20
```

HTML reports land in `target/criterion/report/index.html`.

## Bench groups

| Group              | What it measures                                                             |
|--------------------|------------------------------------------------------------------------------|
| `jit_run`          | A single call to `JitProgram::run()` after one up-front compile.             |
| `full_compile`     | Source → tokens → AST → typed AST → SSA → optimisations → Cranelift JIT.     |
| `native_baseline`  | The same financial calculations expressed as direct `finlang-stdlib` calls.  |

## Reference numbers

Captured on a Linux x86-64 VM (Intel Xeon 2.3 GHz, 2 cores, Cranelift 0.111)
with the default Criterion profile. Treat them as order-of-magnitude reference
points; `full_compile` in particular varied by about 40% between runs.

| Bench                            | Median    |
|----------------------------------|-----------|
| `jit_run/call_price`             | ≈ 28 ns   |
| `jit_run/book_value`             | ≈ 58 ns   |
| `jit_run/option_pricing`         | ≈ 78 ns   |
| `jit_run/bond_portfolio`         | ≈ 1.1 µs  |
| `jit_run/var_calculation`        | ≈ 9 ns    |
| `full_compile/call_price`        | ≈ 40–55 µs |
| `full_compile/option_pricing`    | ≈ 88–100 µs |
| `full_compile/bond_portfolio`    | ≈ 100 µs  |
| `native_baseline/option_pricing` | ≈ 46 ns   |
| `native_baseline/bond_portfolio` | ≈ 100–110 ns |

## Against Python

`compare_python.py` times the same calculations in Python and prints the
tables in the README. Run it after `cargo bench`, which supplies the FinLang
figures.

* **Python** is `math.log`, `math.exp` and `math.erf` in ordinary functions. It
  shares `d1`, `d2` and the discount factor between the price and the Greeks,
  while FinLang recomputes them in each stdlib call. That favours Python.
* **NumPy, one at a time** passes scalars to NumPy with SciPy's `ndtr`. NumPy
  is not built for this; it is shown because people do it.
* **NumPy, batch** prices a whole array of spots in one call. FinLang has no
  equivalent.
* The first table re-runs one compiled program. FinLang programs cannot take
  inputs at run time, so its figures say nothing about pricing new inputs;
  the second table, which recompiles each time, does.

Earlier versions of this file claimed 30×–60× over Python. That came from an
assumed Python time of 5–10 µs, not a measurement, and it was wrong.

### Interpretation

* `jit_run` and `native_baseline` are not always the same work.  The
  example programs deliberately compute several Greeks alongside the
  call price, so `jit_run/option_pricing` does more arithmetic than the
  single `black_scholes` + `bs_delta` calls in the baseline.  Lining
  the two up against each other is a fair comparison of compiler
  overhead given identical inlining decisions; treat the absolute ratios
  as upper bounds on per-call overhead, not as a quality of optimisation.
* `full_compile` is the slow path, tens of microseconds to lex, parse, typecheck,
  lower, optimise, and JIT a small program from source.  Once compiled,
  re-running the program is in the nanosecond range, so the amortised
  cost per evaluation drops sharply over a long-running session.

## Sanity check

The benchmark binary asserts at startup that the JIT result for
`option_pricing.fin` matches the safe-Rust reference within `1e-9`.
A failed sanity check aborts the run *before* Criterion publishes any
numbers, so a green Criterion report is also a numerical-precision
report.
