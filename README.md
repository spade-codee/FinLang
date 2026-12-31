# FinLang

A statically-typed, compiled domain-specific language for financial risk
expressions. FinLang's type system models financial **dimensions** —
`price`, `rate`, `notional`, `years`, `basis_points`, `option_type` — so
that adding a price to a rate is a compile-time error rather than a silent
floating-point bug. Source code is lowered to SSA IR, optimised with
constant-folding and dead-code elimination, and compiled to native x86-64
through Cranelift in both JIT (REPL, scripting) and AOT (`.o` object file)
modes. No LLVM dependency, no garbage collector, no runtime.

```text
let spot:   price = 105.0 as price
let strike: price = 100.0 as price
let vol:    rate  = 0.20
let r:      rate  = 0.05
let t:      years = 0.5

let call_price: price = black_scholes(spot, strike, vol, r, t, Call)
let delta:      rate  = bs_delta    (spot, strike, vol, r, t, Call)
call_price
```

```text
$ finlang run examples/option_pricing.fin
result: 10.201258
```

![FinLang JIT pipeline running an example program](docs/demo.gif)

The type system catches dimensional bugs at edit time — adding a `price`
to a `rate` is a compile-time error, surfaced live in the editor through
the bundled LSP:

![Dimensional type error caught by the LSP](docs/wrongsyntax.gif)

## Why dimensional types

The single most common class of pricing bug — and the most expensive to
spot in production — is a silent unit mismatch: a yield treated as a
discount factor, a notional confused with a price, basis points added to a
rate without dividing by 10 000. FinLang lifts these to the type system:

```text
let x: price = 5.0 as price
let y: rate  = 0.05
x + y       // error[E001]: cannot apply `+` to `price` and `rate`
```

Annotations are checked too: binding a `price` to a `rate` is an error. When
a change of dimension is intended, write it out with `as`. Casting between
`basis_points` and `rate` also converts the scale:

```text
let r: rate = 5.0 as price           // error[E013]
let s: rate = 25.0 as basis_points as rate   // 0.0025
```

The rule table that drives the checker is a flat `static &[DimRule]`
array of 218 entries: every legal arithmetic combination is one row, every
illegal combination produces a tailored error message. Lookup is a linear
scan — no allocation, no hashing, no interior mutability at check time.

## Pipeline

```text
source
   │  finlang-lexer       (logos)
   ▼
tokens
   │  finlang-parser      (hand-written recursive descent)
   ▼
AST
   │  finlang-types       (dimensional rule table + scope stack)
   ▼
typed AST + expr_types
   │  finlang-ir lower    (SSA, basic blocks, phi nodes)
   ▼
SSA IR
   │  finlang-ir opt      (const_fold → dce → validate_ssa)
   ▼
optimised IR
   │  finlang-codegen     (Cranelift JIT or AOT)
   ▼
native x86-64
```

Each layer is a separate crate so the compiler can be re-used as a library
(the REPL, the LSP, integration tests, and the benchmark harness all
share the same lowering passes — there is exactly one source of truth for
FinLang semantics).

## Crates

| Crate             | Responsibility                                       |
| ----------------- | ---------------------------------------------------- |
| `finlang-lexer`   | logos-based tokeniser; `Token` + `Spanned<T>`.       |
| `finlang-parser`  | Hand-written recursive-descent parser with recovery. |
| `finlang-types`   | Dimensional analysis, 218-rule lookup, scope stack.  |
| `finlang-ir`      | SSA IR, constant folding, DCE, SSA validation.       |
| `finlang-codegen` | Cranelift JIT (`JitEngine`) + AOT (`AotEngine`).     |
| `finlang-stdlib`  | Black-Scholes, Greeks, bond pricing, IV solver.      |
| `finlang-cli`     | `finlang` driver: `repl`, `run`, `compile`, `check`. |
| `finlang-lsp`     | Language Server Protocol implementation.             |

## Standard library

| Function                                             | Returns |
| ---------------------------------------------------- | ------- |
| `black_scholes(spot, strike, vol, r, t, opt)`        | `price` |
| `bs_delta(spot, strike, vol, r, t, opt)`             | `rate`  |
| `bs_gamma(spot, strike, vol, r, t)`                  | `rate`  |
| `bs_vega(spot, strike, vol, r, t)`                   | `price` |
| `bs_theta(spot, strike, vol, r, t, opt)`             | `price` |
| `bs_rho(spot, strike, vol, r, t, opt)`               | `price` |
| `implied_vol(target_price, spot, strike, r, t, opt)` | `rate`  |
| `bond_price(face, coupon, ytm, periods)`             | `price` |
| `bond_duration(face, coupon, ytm, periods)`          | `years` |
| `pv01(face, coupon, ytm, periods)`                   | `price` |
| `discount_factor(r, t)`                              | `rate`  |

- Black-Scholes uses **continuously-compounded** rates and lognormal vol;
  `t` is in years.
- Bond functions use **annual discrete compounding**; `periods` is an
  integer count of full years.
- Greeks are returned in natural per-unit form (vega per unit vol, theta
  per year, rho per unit rate). Multiply / divide explicitly to switch to
  basis-point or per-day conventions.
- All numerics are routed through `libm` (`exp`, `log`, `sqrt`, `erf`,
  `pow`) so results are bit-reproducible across host platforms.

## Portfolios

A `portfolio` prices several positions on one underlying together. The `market`
line is shared by every leg:

```text
portfolio Book {
  market spot = 100.0, vol = 0.20, rate = 0.05

  long  10 call  at strike = 105.0 at expiry = 0.5
  short  5 put   at strike = 95.0  at expiry = 0.5
  short  4 stock
}

value(Book)        // -366.819119
```

| Metric                                      | Returns | Meaning                                  |
| ------------------------------------------- | ------- | ---------------------------------------- |
| `value(Book)`                               | `price` | Total value.                             |
| `delta(Book)`, `gamma(Book)`                | `rate`  | First and second sensitivity to spot.    |
| `vega(Book)`, `theta(Book)`, `rho(Book)`    | `price` | Sensitivity to vol, time (per year), rate. |
| `var(Book, 0.95)`                           | `price` | One-day value at risk at that confidence. |

- Instruments are `call`, `put` and `stock`. Sizes are plain counts.
- `market` accepts `spot`, `vol`, `rate` and `expiry`. An option leg sets
  `strike`, and can override `expiry`, `vol` or `rate` with `at`.
- Missing, misspelled, repeated or wrongly dimensioned fields are compile
  errors. Metrics can only be called at the top level, not inside a `fn`.
- `var` is delta-normal: `|delta| × spot × market vol × √(1/252) × z`. It
  ignores gamma, so it understates the risk of books that are short options.

## Runtime errors

`finlang run` and the REPL report these instead of printing a number, and
`finlang run` exits with status 1:

- pricing inputs with no valid result, such as a negative spot
- a `NaN` or infinite final result
- integer division by zero, or a float that does not fit in an `int`
- recursion that goes too deep

## Tooling

### CLI

```sh
finlang repl                      # interactive REPL (default with no args)
finlang run    file.fin           # JIT compile + execute, print result
finlang compile file.fin -o a.o   # AOT to a relocatable object file
finlang check  file.fin           # parse + typecheck only
```

The REPL supports persistent history (`~/.finlang_history`), multiline
brace-balanced input, and the following dot-commands:

| Command         | Behaviour                                     |
| --------------- | --------------------------------------------- |
| `:type <expr>`  | Print the inferred `FinType`.                 |
| `:ir <expr>`    | Print the optimised SSA IR.                   |
| `:bench <expr>` | JIT compile, run for ~1 s, report throughput. |
| `:load <path>`  | Read a file and evaluate its contents.        |
| `:help`         | Command reference.                            |
| `:quit`         | Exit the REPL (`Ctrl-D` also works).          |

### Language Server

`finlang-lsp` speaks LSP over stdio and is consumed by the bundled VS Code
extension at `editor/vscode/`. Supported requests:

- `textDocument/didOpen` / `didChange` / `didClose`
- `publishDiagnostics` — every parse error and type error mapped to a
  precise UTF-16 column range.
- `textDocument/hover` — shows the inferred `FinType` for the expression
  under the cursor.
- `textDocument/completion` — keywords, financial types, `Call`/`Put`,
  every stdlib function (with signature + short doc), and every in-file
  identifier.
- `textDocument/definition` — jumps to the matching `let` / `fn` /
  `portfolio` declaration.

### VS Code extension

```sh
cd editor/vscode
npm ci
npm run compile
```

(`finlang-lsp` must be on `PATH`, or set `finlang.server.path` in the
VS Code settings.)

To try the extension from source, open `editor/vscode` in VS Code and run
the **Debug: Start Extension Host** command after compiling. Dependencies
and compiled JavaScript are generated locally; only source files and the
package lockfile are version-controlled. Use `npm ci` after cloning or
when the lockfile changes to reproduce the dependency versions.

## Build

```sh
cargo build --release --workspace
cargo clippy  --workspace --no-deps --tests --benches -- -D warnings
cargo test    --workspace
```

All crates use `#![forbid(unsafe_code)]` except two. `finlang-stdlib` needs an
exception only for its `#[no_mangle]` attributes. `finlang-codegen` has one
`unsafe` block per supported return type (`f64`, `i64`, `i8`), where the raw
function pointer from Cranelift is `transmute`d before the call, and one that
frees the compiled code. Every `unsafe` block carries a `// SAFETY:` comment.

## Benchmarks

FinLang against Python on the same machine (Linux VM, Xeon 2.3 GHz, Python
3.13, NumPy 2.5). Each row does the same work and gives the same answer.

**Re-running a compiled program:**

| Work                  | FinLang | Python      | NumPy, one at a time |
| --------------------- | ------- | ----------- | -------------------- |
| Call price            | 28 ns   | 231 ns (8×) | 678 ns (25×)         |
| Call price + 3 Greeks | 78 ns   | 338 ns (4×) | 998 ns (13×)         |
| Three-leg book value  | 58 ns   | 533 ns (9×) | 1,564 ns (27×)       |

**Starting up, pricing one call and exiting:** `finlang run` takes 1.6 ms,
`python3` 11 ms, and `python3` with NumPy and SciPy 215 ms.

**Where FinLang is slower:** a program's inputs are compiled into it, so new
inputs mean recompiling, which takes about 40–50 µs for one call price.
Python takes 0.23 µs, and NumPy about 0.015 µs per option in batches of 1,000.
Use NumPy to price many different options.

```sh
cargo build --release
cargo bench --bench portfolio_bench
python3 benches/compare_python.py
```

Method and full figures: [`benches/BENCHMARKS.md`](benches/BENCHMARKS.md). The
benchmark first checks that the JIT matches the safe-Rust reference to `1e-9`,
and the script checks that Python and FinLang agree.

## Examples

| Example                        | Demonstrates                                  |
| ------------------------------ | --------------------------------------------- |
| `examples/option_pricing.fin`  | Black-Scholes call + first-order Greeks.      |
| `examples/bond_portfolio.fin`  | Multi-bond PV with explicit dimensional math. |
| `examples/var_calculation.fin` | One-day delta-normal VaR.                     |
| `examples/option_book.fin`     | A `portfolio` with its value, delta and VaR.  |

## Project layout

```
.
├── Cargo.toml              workspace manifest
├── README.md               this file
├── benches/
│   ├── portfolio_bench.rs  Criterion benchmark
│   ├── compare_python.py   FinLang against Python and NumPy
│   └── BENCHMARKS.md       methodology + reference numbers
├── crates/
│   ├── finlang-lexer/
│   ├── finlang-parser/
│   ├── finlang-types/
│   ├── finlang-stdlib/
│   ├── finlang-ir/
│   ├── finlang-codegen/
│   ├── finlang-cli/
│   └── finlang-lsp/
├── editor/
│   └── vscode/             VS Code extension (manifest + TextMate grammar)
└── examples/               sample `.fin` programs
```

## License

APACHE 2.0.
