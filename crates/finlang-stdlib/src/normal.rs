//! Standard normal distribution helpers.
//!
//! These are deliberately implemented in terms of `libm::erf` and `libm::exp`
//! rather than `f64::erf`/`f64::exp` so that values are bit-for-bit
//! reproducible across host platforms. Cranelift-JITed FinLang code calls into
//! the same `libm` routines, which is the property the rest of the toolchain
//! depends on for cross-platform determinism.

use core::f64::consts::PI;

/// Cumulative distribution function of the standard normal `N(0, 1)`.
///
/// Computed as `0.5 * (1 + erf(x / sqrt(2)))`. The accuracy of `libm::erf`
/// (≈ 1 ulp on the relevant range) is more than sufficient for option
/// pricing.
#[inline]
pub fn norm_cdf(x: f64) -> f64 {
    0.5 * (1.0 + libm::erf(x / libm::sqrt(2.0)))
}

/// Probability density function of the standard normal `N(0, 1)`.
///
/// `phi(x) = exp(-x^2 / 2) / sqrt(2 * pi)`.
#[inline]
pub fn norm_pdf(x: f64) -> f64 {
    libm::exp(-0.5 * x * x) / libm::sqrt(2.0 * PI)
}

/// Inverse of [`norm_cdf`]: the `x` with `norm_cdf(x) == p`, for `0 < p < 1`.
///
/// Bisection on the CDF. It is slower than a rational approximation but has no
/// coefficients to get wrong, and it is as accurate as `norm_cdf` itself.
pub fn norm_quantile(p: f64) -> f64 {
    // norm_cdf(-40) is 0 and norm_cdf(40) is 1 in f64.
    let (mut lo, mut hi) = (-40.0_f64, 40.0_f64);
    loop {
        let mid = 0.5 * (lo + hi);
        if mid <= lo || mid >= hi {
            return mid;
        }
        if norm_cdf(mid) < p {
            lo = mid;
        } else {
            hi = mid;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{norm_cdf, norm_quantile};

    #[test]
    fn quantile_matches_published_values() {
        for (p, z) in [
            (0.5, 0.0),
            (0.9, 1.281_551_565_544_600_4),
            (0.95, 1.644_853_626_951_472_2),
            (0.99, 2.326_347_874_040_840_8),
            (0.025, -1.959_963_984_540_054),
        ] {
            assert!((norm_quantile(p) - z).abs() < 1e-12, "p = {p}");
        }
    }

    #[test]
    fn quantile_inverts_the_cdf() {
        for i in 1..100 {
            let p = f64::from(i) / 100.0;
            assert!((norm_cdf(norm_quantile(p)) - p).abs() < 1e-15);
        }
    }
}
