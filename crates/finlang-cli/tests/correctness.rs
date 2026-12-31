//! End-to-end regression tests: each program here once printed a wrong
//! number, crashed the process, or was accepted when it should not be.

use std::path::PathBuf;
use std::process::Command;

struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(name: &str, source: &str) -> Outcome {
    let path: PathBuf =
        std::env::temp_dir().join(format!("finlang_{}_{name}.fin", std::process::id()));
    std::fs::write(&path, source).expect("write program");
    let out = Command::new(env!("CARGO_BIN_EXE_finlang"))
        .args(["--quiet", "run"])
        .arg(&path)
        .output()
        .expect("spawn finlang");
    let _ = std::fs::remove_file(&path);
    Outcome {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).trim().to_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn gives(name: &str, source: &str, expected: f64) {
    let out = run(name, source);
    assert_eq!(out.code, Some(0), "{name}: {}", out.stderr);
    let got: f64 = out.stdout.parse().expect("numeric output");
    assert!(
        (got - expected).abs() < 1e-9,
        "{name}: expected {expected}, got {got}"
    );
}

fn fails(name: &str, source: &str, message: &str) {
    let out = run(name, source);
    assert_eq!(out.code, Some(1), "{name}: {} {}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{name} printed {}", out.stdout);
    assert!(out.stderr.contains(message), "{name}: {}", out.stderr);
}

#[test]
fn basis_point_casts_convert_the_scale() {
    gives("bp_literal", "25.0 as basis_points as rate", 0.0025);
    gives(
        "bp_var",
        "let b: basis_points = 25.0\nlet r: rate = b as rate\nr",
        0.0025,
    );
    gives("rate_bp", "let r: rate = 0.0025\nr as basis_points", 25.0);
    gives(
        "bp_div",
        "let r: rate = 25.0 as basis_points / 10000.0\nr",
        0.0025,
    );
    gives("rate_literal", "25.0 as rate", 25.0);
}

#[test]
fn let_annotation_must_match_the_value() {
    fails(
        "price_rate",
        "let p: price = 100.0\nlet r: rate = p\nr",
        "declared `rate`",
    );
    fails(
        "bp_rate",
        "let b: basis_points = 25.0\nlet r: rate = b\nr",
        "declared `rate`",
    );
    fails(
        "nested",
        "fn f(p: price) -> rate { let r: rate = p\n r }\nf(1.0 as price)",
        "declared `rate`",
    );
    gives(
        "explicit",
        "let p: price = 100.0\nlet r: rate = p as rate\nr",
        100.0,
    );
}

#[test]
fn whole_number_literals_take_the_needed_type() {
    gives("int_price", "let p: price = 100\np + p", 200.0);
    gives("int_ratio", "let t: years = 1 / 4\nt", 0.25);
    gives("int_mixed", "let p: price = 100.0\np * 2", 200.0);
    gives("int_int", "let n: int = 2 + 3\nn * 2", 10.0);
    gives("int_div", "let n: int = 7\nn / 2", 3.0);
    gives("int_neg", "let p: price = -5\np", -5.0);
    gives(
        "int_args",
        "black_scholes(100, 100, 0.2, 0.05, 1, Call)",
        10.450_583_572_185_565,
    );
}

#[test]
fn return_works() {
    gives(
        "ret",
        "fn f(x: price) -> price { return x }\nf(2.0 as price)",
        2.0,
    );
    let early = "fn f(x: price) -> price { if x > (0.0 as price) { return x }\n x - x }\n";
    gives("early_taken", &format!("{early}f(3.0 as price)"), 3.0);
    gives("early_skipped", &format!("{early}f(-3.0 as price)"), 0.0);
    let one_arm = "fn f(x: int) -> int { if x > 0 { return x } else { x * 10 } }\n";
    gives("one_arm_ret", &format!("{one_arm}f(4)"), 4.0);
    gives("one_arm_value", &format!("{one_arm}f(-4)"), -40.0);
    let both = "fn f(x: int) -> int { if x > 0 { return 1 } else { return 2 } }\n";
    gives("both_a", &format!("{both}f(1)"), 1.0);
    gives("both_b", &format!("{both}f(-1)"), 2.0);
    gives(
        "after",
        "fn f(x: price) -> price { return x\n if x > x { x } else { x + x } }\nf(2.0 as price)",
        2.0,
    );
}

#[test]
fn return_is_type_checked() {
    fails(
        "ret_wrong",
        "fn f(x: price) -> price { return 0.5 as rate }\nf(1.0 as price)",
        "returns `price`",
    );
    fails(
        "ret_wrong_arm",
        "fn f(x: price) -> price { if x > x { return x } else { 0.5 as rate } }\nf(1.0 as price)",
        "error",
    );
    fails(
        "no_value",
        "fn f(x: price) -> price { let y: price = x }\nf(1.0 as price)",
        "must give a `price`",
    );
}

#[test]
fn recursion_is_bounded() {
    fails(
        "endless",
        "fn f(x: price) -> price { f(x) }\nf(1.0 as price)",
        "recursion went too deep",
    );
    // Must unwind promptly rather than explore 2^depth calls.
    fails(
        "endless_twice",
        "fn f(x: int) -> int { f(x) + f(x) + x / 0 }\nf(1)",
        "recursion went too deep",
    );
    fails(
        "fault_then_endless",
        "fn f(x: int) -> int { let y: int = x / 0\n f(y) + f(y) }\nf(1)",
        "recursion went too deep",
    );
    gives(
        "factorial",
        "fn fact(n: int) -> int { if n <= 1 { 1 } else { n * fact(n - 1) } }\nfact(10)",
        3_628_800.0,
    );
    gives(
        "deep",
        "fn sum(n: int) -> int { if n <= 0 { 0 } else { n + sum(n - 1) } }\nsum(2000)",
        2_001_000.0,
    );
}

#[test]
fn bad_arithmetic_is_reported() {
    let ab = "let a: int = 5\nlet b: int = 0\n";
    fails(
        "int_div0",
        &format!("{ab}a / b"),
        "integer division by zero",
    );
    fails(
        "int_rem0",
        &format!("{ab}a % b"),
        "integer division by zero",
    );
    let pq = "let p: price = 1.0\nlet q: price = 0.0\n";
    fails("inf_int", &format!("{pq}(p / q) as int"), "does not fit");
    fails("inf", &format!("{pq}p / q"), "infinite");
}

#[test]
fn invalid_pricing_inputs_are_reported() {
    fails(
        "neg_spot",
        "black_scholes(-5.0 as price, 100.0 as price, 0.2, 0.05, 0.5, Call)",
        "`black_scholes` has no valid result",
    );
    fails(
        "bad_iv",
        "implied_vol(500.0 as price, 100.0 as price, 100.0 as price, 0.05, 0.5, Call)",
        "`implied_vol` has no valid result",
    );
}

#[test]
fn programs_with_nothing_to_run_say_so() {
    fails("empty", "", "nothing to evaluate");
}

#[test]
fn unpriced_portfolio_warns() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/var_calculation.fin"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_finlang"))
        .args(["run", path])
        .output()
        .expect("spawn finlang");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("`HedgedBook`") && err.contains("not priced"),
        "{err}"
    );
}
