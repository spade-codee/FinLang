//! Vocabulary of `portfolio` blocks: instruments, fields, and the metric
//! functions (`value(Book)`, `delta(Book)`, …) that read them.

use thiserror::Error;

use crate::ty::FinType;

/// What a portfolio leg holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instrument {
    /// European call.
    Call,
    /// European put.
    Put,
    /// The underlying itself.
    Stock,
}

impl Instrument {
    /// Look up an instrument by its source name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "call" => Some(Self::Call),
            "put" => Some(Self::Put),
            "stock" => Some(Self::Stock),
            _ => None,
        }
    }

    /// Fields an `at` clause may set on this instrument.
    #[must_use]
    pub fn leg_fields(self) -> &'static [&'static str] {
        match self {
            Self::Call | Self::Put => &["strike", "expiry", "vol", "rate"],
            Self::Stock => &[],
        }
    }

    /// Fields this instrument needs, from its own clauses or the `market` line.
    #[must_use]
    pub fn required_fields(self) -> &'static [&'static str] {
        match self {
            Self::Call | Self::Put => &["spot", "strike", "vol", "rate", "expiry"],
            Self::Stock => &["spot"],
        }
    }
}

/// Fields a `market` line may set.
pub const MARKET_FIELDS: &[&str] = &["spot", "vol", "rate", "expiry"];

/// The type each portfolio field must have.
#[must_use]
pub fn field_type(field: &str) -> Option<FinType> {
    match field {
        "spot" | "strike" => Some(FinType::Price),
        "vol" | "rate" => Some(FinType::Rate),
        "expiry" => Some(FinType::Years),
        _ => None,
    }
}

/// A function that takes a portfolio and returns one number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// Total present value.
    Value,
    /// Sensitivity to spot.
    Delta,
    /// Second-order sensitivity to spot.
    Gamma,
    /// Sensitivity to volatility.
    Vega,
    /// Sensitivity to time, per year.
    Theta,
    /// Sensitivity to the interest rate.
    Rho,
    /// One-day delta-normal value at risk.
    Var,
}

impl Metric {
    /// Every metric, in documentation order.
    pub const ALL: [Self; 7] = [
        Self::Value,
        Self::Delta,
        Self::Gamma,
        Self::Vega,
        Self::Theta,
        Self::Rho,
        Self::Var,
    ];

    /// Look up a metric by its source name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.name() == name)
    }

    /// Source name of the metric function.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Delta => "delta",
            Self::Gamma => "gamma",
            Self::Vega => "vega",
            Self::Theta => "theta",
            Self::Rho => "rho",
            Self::Var => "var",
        }
    }

    /// Number of arguments, including the portfolio.
    #[must_use]
    pub fn arity(self) -> usize {
        match self {
            Self::Var => 2,
            _ => 1,
        }
    }

    /// Type of the result.
    #[must_use]
    pub fn result_type(self) -> FinType {
        match self {
            Self::Delta | Self::Gamma => FinType::Rate,
            _ => FinType::Price,
        }
    }

    /// Signature shown by editors.
    #[must_use]
    pub fn signature(self) -> String {
        let confidence = if self == Self::Var { ", rate" } else { "" };
        format!(
            "fn {}(portfolio{confidence}) -> {}",
            self.name(),
            self.result_type()
        )
    }

    /// One-line description shown by editors.
    #[must_use]
    pub fn doc(self) -> &'static str {
        match self {
            Self::Value => "Total value of a portfolio's legs.",
            Self::Delta => "Portfolio sensitivity to spot (ΔV/ΔS).",
            Self::Gamma => "Portfolio second-order sensitivity to spot (Δ²V/ΔS²).",
            Self::Vega => "Portfolio sensitivity to volatility (ΔV/Δσ).",
            Self::Theta => "Portfolio sensitivity to time, per year.",
            Self::Rho => "Portfolio sensitivity to the interest rate (ΔV/Δr).",
            Self::Var => {
                "One-day value at risk at a confidence such as `0.95`. \
                 Uses delta only, so it can understate the risk of option-heavy books."
            }
        }
    }
}

/// Everything that can be wrong with a portfolio block or its use.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum PortfolioProblem {
    /// The leg names something FinLang cannot price.
    #[error("unknown instrument `{0}`; expected `call`, `put` or `stock`")]
    UnknownInstrument(String),
    /// A field that does not belong where it was written.
    #[error("{owner} has no field `{field}`{}", allowed_note(.allowed))]
    UnknownField {
        /// The field as written.
        field: String,
        /// `market` or the instrument name.
        owner: String,
        /// Fields that would be accepted.
        allowed: &'static [&'static str],
    },
    /// The same field was set twice.
    #[error("`{0}` is set more than once")]
    DuplicateField(String),
    /// A field the instrument needs is set nowhere.
    #[error("`{owner}` needs `{field}`; set it {}", where_to_set(.field))]
    MissingField {
        /// The missing field.
        field: &'static str,
        /// The instrument or metric that needs it.
        owner: String,
    },
    /// A field has the wrong dimension.
    #[error("`{field}` must be `{expected}`, found `{found}`")]
    FieldType {
        /// The field name.
        field: String,
        /// The type it must have.
        expected: FinType,
        /// The type it has.
        found: FinType,
    },
    /// A leg size carries a dimension.
    #[error("a leg size is a plain count such as `10`, found `{0}`")]
    SizeType(FinType),
    /// A portfolio name was used as an ordinary value.
    #[error("`{0}` is a portfolio, not a value; use `value({0})`, `delta({0})` or another metric")]
    NotAValue(String),
    /// A metric was called on something other than a portfolio.
    #[error("the first argument of `{0}` must be the name of a portfolio defined above")]
    NotAPortfolio(&'static str),
    /// A metric was called inside a function body.
    #[error("`{0}` can only be used at the top level, not inside a function")]
    InsideFunction(&'static str),
}

fn allowed_note(allowed: &[&str]) -> String {
    if allowed.is_empty() {
        return String::new();
    }
    format!("; expected one of: {}", allowed.join(", "))
}

fn where_to_set(field: &str) -> String {
    match field {
        "strike" => "with `at strike = …`".to_owned(),
        "spot" => "on the `market` line".to_owned(),
        _ => format!("on the `market` line or with `at {field} = …`"),
    }
}
