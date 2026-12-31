//! Parametric value at risk.

use crate::normal::norm_quantile;

/// Trading days per year, used to scale annual volatility to one day.
const TRADING_DAYS: f64 = 252.0;

/// One-day delta-normal value at risk, as a positive loss.
///
/// `|delta| * spot * vol * sqrt(1 / 252) * z(confidence)`, where `delta` is the
/// position's total delta and `vol` is annualised.  Gamma is ignored, so this
/// understates the risk of positions dominated by short options.
///
/// Returns `NaN` for a non-positive spot, a negative vol, or a confidence that
/// is not strictly between 0.5 and 1.
#[must_use]
pub fn delta_var(delta: f64, spot: f64, vol: f64, confidence: f64) -> f64 {
    let valid = spot > 0.0 && vol >= 0.0 && confidence > 0.5 && confidence < 1.0;
    if !valid {
        return f64::NAN;
    }
    libm::fabs(delta) * spot * vol * libm::sqrt(1.0 / TRADING_DAYS) * norm_quantile(confidence)
}
