//! Runtime fault reporting for compiled FinLang code.
//!
//! Compiled code cannot unwind or return a `Result`, so a failing operation
//! records a [`Fault`] here, yields a dummy value, and lets the program finish.
//! The host brackets each run with [`begin_run`] / [`end_run`] and discards the
//! program's value if a fault was recorded.
//!
//! Code running with no host (an AOT object file) has nobody to report to, so
//! a fault there prints a message and aborts rather than continue with a dummy
//! value.  Invalid pricing inputs are the exception: they yield `NaN`.

use std::cell::Cell;

/// Stack that recursive FinLang calls may use before [`Fault::RecursionLimit`].
///
/// Half of the 1 MiB main-thread stack on Windows, the smallest default among
/// supported hosts.
const RECURSION_STACK_BYTES: usize = 512 * 1024;

/// Something that went wrong while a compiled program was running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// A function called itself until the stack budget ran out.
    RecursionLimit,
    /// Integer `/` or `%` with a zero divisor.
    DivideByZero,
    /// A float with no `i64` equivalent (NaN, infinite or too large) was cast.
    IntConversion,
    /// The named stdlib function has no valid result for its inputs.
    InvalidInput(&'static str),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::RecursionLimit => {
                write!(f, "recursion went too deep; does the function ever stop?")
            }
            Fault::DivideByZero => write!(f, "integer division by zero"),
            Fault::IntConversion => write!(f, "value does not fit in an `int`"),
            Fault::InvalidInput(name) => {
                write!(f, "`{name}` has no valid result for these inputs")
            }
        }
    }
}

impl std::error::Error for Fault {}

thread_local! {
    static HOSTED: Cell<bool> = const { Cell::new(false) };
    static FAULT: Cell<Option<Fault>> = const { Cell::new(None) };
    static DEPTH: Cell<usize> = const { Cell::new(0) };
    static STACK_BASE: Cell<usize> = const { Cell::new(0) };
}

/// Start recording faults on this thread, clearing any earlier one.
pub fn begin_run() {
    HOSTED.set(true);
    FAULT.set(None);
    DEPTH.set(0);
}

/// Stop recording and return the fault recorded since [`begin_run`], if any.
pub fn end_run() -> Option<Fault> {
    HOSTED.set(false);
    FAULT.take()
}

fn raise(fault: Fault) {
    if HOSTED.get() {
        // The first fault wins, except that a recursion fault must always be
        // recorded: `enter` relies on it to unwind the pending calls.
        if FAULT.get().is_none() || fault == Fault::RecursionLimit {
            FAULT.set(Some(fault));
        }
    } else if !matches!(fault, Fault::InvalidInput(_)) {
        eprintln!("finlang runtime error: {fault}");
        std::process::abort();
    }
}

/// Pass `value` through, recording a fault if it is NaN.
pub(crate) fn checked(name: &'static str, value: f64) -> f64 {
    if value.is_nan() {
        raise(Fault::InvalidInput(name));
    }
    value
}

/// Enter a recursive function.  Returns `false` if it must return at once.
///
/// After a recursion fault every further entry is refused, so the calls still
/// pending on the stack unwind promptly.
pub(crate) fn enter() -> bool {
    if FAULT.get() == Some(Fault::RecursionLimit) {
        return false;
    }
    let marker = 0_u8;
    let here = std::ptr::addr_of!(marker) as usize;
    let depth = DEPTH.get();
    if depth == 0 {
        STACK_BASE.set(here);
    } else if STACK_BASE.get().abs_diff(here) > RECURSION_STACK_BYTES {
        raise(Fault::RecursionLimit);
        return false;
    }
    DEPTH.set(depth + 1);
    true
}

/// Leave a function that [`enter`] admitted.
pub(crate) fn leave() {
    DEPTH.set(DEPTH.get().saturating_sub(1));
}

/// Integer division.  `i64::MIN / -1` wraps, matching constant folding.
pub(crate) fn int_div(lhs: i64, rhs: i64) -> i64 {
    if rhs == 0 {
        raise(Fault::DivideByZero);
        return 0;
    }
    lhs.wrapping_div(rhs)
}

/// Integer remainder.  `i64::MIN % -1` is zero, matching constant folding.
pub(crate) fn int_rem(lhs: i64, rhs: i64) -> i64 {
    if rhs == 0 {
        raise(Fault::DivideByZero);
        return 0;
    }
    lhs.wrapping_rem(rhs)
}

/// Truncate a float to an integer.
pub(crate) fn to_int(value: f64) -> i64 {
    // 2^63 is exact as an f64; `i64::MAX` is not.
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&value) {
        value as i64
    } else {
        raise(Fault::IntConversion);
        0
    }
}
