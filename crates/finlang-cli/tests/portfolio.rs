//! End-to-end tests for `portfolio` blocks and their metrics.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

fn run(name: &str, source: &str) -> (Option<i32>, String, String) {
    // Tests run in parallel and may reuse a name, so number the files.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let file = format!("finlang_pf_{}_{id}_{name}.fin", std::process::id());
    let path: PathBuf = std::env::temp_dir().join(file);
    std::fs::write(&path, source).expect("write program");
    let out = Command::new(env!("CARGO_BIN_EXE_finlang"))
        .args(["--quiet", "run"])
        .arg(&path)
        .output()
        .expect("spawn finlang");
    let _ = std::fs::remove_file(&path);
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn eval(name: &str, source: &str) -> f64 {
    let (code, stdout, stderr) = run(name, source);
    assert_eq!(code, Some(0), "{name}: {stderr}");
    stdout.parse().expect("numeric output")
}

fn gives(name: &str, source: &str, expected: f64) {
    let got = eval(name, source);
    assert!(
        (got - expected).abs() < 1e-9 * expected.abs().max(1.0),
        "{name}: expected {expected}, got {got}"
    );
}

fn fails(name: &str, source: &str, message: &str) {
    let (code, stdout, stderr) = run(name, source);
    assert_eq!(code, Some(1), "{name}: {stdout} {stderr}");
    assert!(stderr.contains(message), "{name}: {stderr}");
}

/// The book of `examples/option_book.fin` with a chosen market.
fn book(spot: f64, vol: f64, rate: f64) -> String {
    format!(
        "portfolio Book {{
  market spot = {spot:?}, vol = {vol:?}, rate = {rate:?}
  long  10 call at strike = 105.0 at expiry = 0.5
  short  5 put  at strike = 95.0  at expiry = 0.5
  short  4 stock
}}
"
    )
}

#[test]
fn metrics_match_an_independent_calculation() {
    // Reference values computed in Python from the textbook formulas.
    let b = book(100.0, 0.2, 0.05);
    gives("value", &format!("{b}value(Book)"), -366.819_118_540_102_75);
    gives("delta", &format!("{b}delta(Book)"), 1.965_949_200_546_489_1);
    gives("gamma", &format!("{b}gamma(Book)"), 0.163_668_030_912_673_8);
    gives("vega", &format!("{b}vega(Book)"), 163.668_030_912_673_83);
    gives("var", &format!("{b}var(Book, 0.95)"), 4.074_077_382_604_38);
}

#[test]
fn shipped_example_prints_its_documented_value() {
    let example = include_str!("../../../examples/option_book.fin");
    assert!(example.contains("value(Book)     = -366.819119"));
    let got = eval("example", example);
    assert!((got - -366.819_119).abs() < 1e-6, "got {got}");
}

#[test]
fn greeks_are_the_slopes_of_value() {
    let value = |name: &str, s, v, r| eval(name, &format!("{}value(Book)", book(s, v, r)));
    let metric = |m: &str| eval(m, &format!("{}{m}(Book)", book(100.0, 0.2, 0.05)));
    let slope = |up: f64, down: f64, h: f64| (up - down) / (2.0 * h);

    let ds = slope(
        value("s_up", 100.01, 0.2, 0.05),
        value("s_dn", 99.99, 0.2, 0.05),
        0.01,
    );
    let dv = slope(
        value("v_up", 100.0, 0.2001, 0.05),
        value("v_dn", 100.0, 0.1999, 0.05),
        1e-4,
    );
    let dr = slope(
        value("r_up", 100.0, 0.2, 0.0501),
        value("r_dn", 100.0, 0.2, 0.0499),
        1e-4,
    );
    assert!((metric("delta") - ds).abs() < 1e-5);
    assert!((metric("vega") - dv).abs() < 1e-3);
    assert!((metric("rho") - dr).abs() < 1e-3);

    // The Black-Scholes equation ties theta to the other metrics.
    let (s, v, r) = (100.0, 0.2, 0.05);
    let residual =
        metric("theta") + 0.5 * v * v * s * s * metric("gamma") + r * s * metric("delta")
            - r * metric("value");
    assert!(residual.abs() < 1e-9, "residual {residual}");
}

#[test]
fn a_leg_can_override_the_market() {
    gives(
        "override",
        "portfolio B {\n market spot = 100, vol = 0.9, rate = 0.05, expiry = 1\n \
         long 1 call at strike = 100 at vol = 0.2\n}\nvalue(B)",
        10.450_583_572_185_565,
    );
}

#[test]
fn fields_can_use_variables_and_other_portfolios() {
    let src = "let spot: price = 100.0
let n: int = 3
let shift: basis_points = 100.0
portfolio A { market spot, vol = 0.2, rate = shift as rate
  long n stock }
portfolio B { market spot = spot + (1.0 as price)
  long n * 2 stock
  short 0.5 stock }
";
    gives("vars_a", &format!("{src}value(A)"), 300.0);
    gives("vars_b", &format!("{src}value(B)"), 555.5);
    gives("sum", &format!("{src}value(A) + value(B)"), 855.5);
    gives(
        "in_if",
        &format!("{src}if delta(A) > delta(B) {{ value(A) }} else {{ value(B) }}"),
        555.5,
    );
}

#[test]
fn metric_and_field_names_stay_usable() {
    let b = book(100.0, 0.2, 0.05);
    gives(
        "delta_var",
        &format!("{b}let delta: rate = delta(Book)\ndelta"),
        1.965_949_200_546_489_1,
    );
    gives(
        "user_fn",
        "fn value(x: price) -> price { x + x }\nvalue(2.0 as price)",
        4.0,
    );
    gives(
        "names",
        "let market: price = 1\nlet call: price = 2\nlet spot: price = 3\nmarket + call + spot",
        6.0,
    );
}

#[test]
fn an_empty_portfolio_is_worth_nothing() {
    gives("empty", "portfolio E {}\nvalue(E)", 0.0);
    fails("alone", "portfolio E {}", "nothing to evaluate");
}

#[test]
fn mistakes_in_a_portfolio_are_compile_errors() {
    let with = |leg: &str| {
        format!("portfolio B {{\n market spot = 100, vol = 0.2, rate = 0.05\n {leg}\n}}\nvalue(B)")
    };
    let cases = [
        (
            "no_strike",
            "long 1 call at expiry = 1",
            "`call` needs `strike`",
        ),
        (
            "no_expiry",
            "long 1 put at strike = 90",
            "`put` needs `expiry`",
        ),
        (
            "bad_name",
            "long 1 calls at strike = 90",
            "unknown instrument `calls`",
        ),
        (
            "bad_field",
            "long 1 call at banana = 100.0 as price at strike = 90 at expiry = 1",
            "no field `banana`",
        ),
        (
            "stock_strike",
            "long 1 stock at strike = 90",
            "no field `strike`",
        ),
        (
            "leg_spot",
            "long 1 call at spot = 90 at strike = 90 at expiry = 1",
            "no field `spot`",
        ),
        (
            "twice",
            "long 1 call at strike = 90 at strike = 95 at expiry = 1",
            "set more than once",
        ),
        (
            "wrong_unit",
            "long 1 call at strike = 0.05 as rate at expiry = 1",
            "`strike` must be `price`",
        ),
        (
            "bp_vol",
            "long 1 call at strike = 90 at expiry = 1 at vol = 20 as basis_points",
            "`vol` must be `rate`",
        ),
        ("size", "long 1000.0 as notional stock", "plain count"),
    ];
    for (name, leg, message) in cases {
        fails(name, &with(leg), message);
    }
    fails(
        "market_strike",
        "portfolio B { market spot = 1, strike = 2 }\nvalue(B)",
        "no field `strike`",
    );
    fails(
        "no_spot",
        "portfolio B { long 1 stock }\nvalue(B)",
        "needs `spot`",
    );
}

#[test]
fn misused_portfolios_are_compile_errors() {
    let b = book(100.0, 0.2, 0.05);
    fails(
        "as_value",
        &format!("{b}Book"),
        "is a portfolio, not a value",
    );
    fails(
        "not_pf",
        "let p: price = 1\nvalue(p)",
        "name of a portfolio",
    );
    fails(
        "too_early",
        &format!("let v: price = value(Book)\n{b}v"),
        "name of a portfolio",
    );
    fails("arity", &format!("{b}var(Book)"), "expects 2 argument");
    fails(
        "in_fn",
        &format!("{b}fn f(x: price) -> price {{ value(Book) }}\nf(1.0 as price)"),
        "not inside a function",
    );
    fails(
        "var_unit",
        &format!("{b}var(Book, 0.95 as price)"),
        "has wrong type",
    );
    fails(
        "var_vol",
        "portfolio S { market spot = 100\n long 1 stock }\nvar(S, 0.95)",
        "`var` needs `vol`",
    );
}

#[test]
fn invalid_numbers_are_runtime_errors() {
    let b = book(100.0, 0.2, 0.05);
    fails(
        "conf_percent",
        &format!("{b}var(Book, 95)"),
        "`var` has no valid result",
    );
    fails(
        "conf_one",
        &format!("{b}var(Book, 1.0)"),
        "`var` has no valid result",
    );
    fails(
        "neg_vol",
        &format!("{}value(Book)", book(100.0, -0.2, 0.05)),
        "no valid result",
    );
}
