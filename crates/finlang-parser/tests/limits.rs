//! Oversized expressions must give a diagnostic, not overflow the stack.

use finlang_parser::{error::ParseError, parse_str};

fn too_complex(source: &str) -> bool {
    parse_str(source)
        .errors
        .iter()
        .any(|e| matches!(e, ParseError::ExpressionTooComplex { .. }))
}

#[test]
fn deep_nesting_is_reported() {
    let n = 20_000;
    assert!(too_complex(&format!(
        "{}1.0{}",
        "(".repeat(n),
        ")".repeat(n)
    )));
    assert!(too_complex(&"[".repeat(n)));
    assert!(too_complex(&"f(".repeat(n)));
    assert!(too_complex(&"{".repeat(n)));
    assert!(too_complex(&"if ".repeat(n)));
}

#[test]
fn long_operator_chains_are_reported() {
    for op in [" + 1.0", " * 1.0", " && true", " || true"] {
        assert!(too_complex(&format!("1.0{}", op.repeat(20_000))), "{op}");
    }
}

#[test]
fn nesting_and_chains_share_one_limit() {
    // Each part is within bounds; together they are not.
    let group = |inner: &str| format!("({inner}{})", " + 1.0".repeat(100));
    let source = (0..40).fold("1.0".to_owned(), |e, _| group(&e));
    assert!(too_complex(&source));
    assert!(too_complex(&format!("x{}", "[0]".repeat(20_000))));
    assert!(too_complex(&format!("x{}", " as price".repeat(20_000))));
}

#[test]
fn ordinary_sizes_still_parse() {
    let nested = format!("{}1.0{}", "(".repeat(40), ")".repeat(40));
    assert!(parse_str(&nested).errors.is_empty());
    let chain = format!("1.0{}", " + 1.0".repeat(200));
    assert!(parse_str(&chain).errors.is_empty());
}
