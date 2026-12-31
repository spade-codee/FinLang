# Changelog

## 1.0.1 (unreleased)

### Fixed

- `let` annotations are checked. `let r: rate = some_price` used to compile
  silently; it is now error E013.
- Casting between `basis_points` and `rate` converts the scale, so
  `25.0 as basis_points as rate` is `0.0025` instead of `25.0`.
- `examples/var_calculation.fin` applies the one-day horizon and prints 11.39
  instead of 180.86. The reference values in `bond_portfolio.fin` are corrected.
- `return` works, including early returns such as `if x > y { return x }`, and
  its value is checked against the declared type (E014, E015, E016).
- Functions whose body has no value are rejected instead of returning 0.
- Whole-number literals work where a decimal is expected
  (`let p: price = 100`).
- Runaway recursion, integer division by zero and out-of-range `as int` casts
  report an error instead of killing the process.
- Invalid pricing inputs and non-finite results are errors with exit status 1.
- `portfolio` blocks print a "not priced yet" warning, and no longer emit a
  function that always returns 0.
- `finlang --version` matches the release version.

### Upgrading

- Code that divided by 10,000 after `basis_points as rate` must drop that
  division. `basis_points / 10000.0` still gives a `rate`.
- Annotations that relabelled a value need an explicit `as`.
