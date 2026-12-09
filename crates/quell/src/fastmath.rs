//! Branch-free single-precision approximations of the transcendental
//! functions used on the per-bin hot path.
//!
//! Every function here is straight-line code with no table lookups and no
//! library calls, so the compiler can vectorise the loops that call them.
//! Accuracy is around one part in 10^7, far below anything audible.

// The published coefficients are kept digit for digit.
#![allow(clippy::excessive_precision)]

/// `e^x`, with the argument clamped to `[-87, 88]` so the result is always a
/// finite, normal float.
#[inline(always)]
pub fn exp(x: f32) -> f32 {
    const LOG2E: f32 = std::f32::consts::LOG2_E;
    const LN2_HI: f32 = 0.693_359_375;
    const LN2_LO: f32 = -2.121_944_4e-4;
    // 1.5 * 2^23: adding and subtracting rounds to the nearest integer.
    const ROUND: f32 = 12_582_912.0;

    let x = x.max(-87.0).min(88.0);
    let n = (x * LOG2E + ROUND) - ROUND;
    let r = x - n * LN2_HI - n * LN2_LO;
    let p = ((((1.987_569_150_0e-4 * r + 1.398_199_950_7e-3) * r + 8.333_451_907_3e-3) * r
        + 4.166_579_589_4e-2)
        * r
        + 1.666_666_545_9e-1)
        * r
        + 5.000_000_120_1e-1;
    let y = p * (r * r) + r + 1.0;
    // SAFETY: `n` is an integer-valued float in [-126, 127] because `x` was
    // clamped above (a NaN input is replaced by the lower clamp).
    let n = unsafe { n.to_int_unchecked::<i32>() };
    y * f32::from_bits(((n + 127) << 23) as u32)
}

/// Natural logarithm of a positive, normal float.
#[inline(always)]
pub fn ln(x: f32) -> f32 {
    let bits = x.to_bits();
    let e = ((bits >> 23) & 0xff) as i32 - 126;
    // Mantissa in [0.5, 1).
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f00_0000);
    let small = m < std::f32::consts::FRAC_1_SQRT_2;
    let e = (e - small as i32) as f32;
    let f = if small { m + m - 1.0 } else { m - 1.0 };
    let z = f * f;
    let p = ((((((((7.037_683_629_2e-2 * f - 1.151_461_031_0e-1) * f + 1.167_699_874_0e-1)
        * f
        - 1.242_014_084_6e-1)
        * f
        + 1.424_932_278_7e-1)
        * f
        - 1.666_805_766_5e-1)
        * f
        + 2.000_071_476_5e-1)
        * f
        - 2.499_999_399_3e-1)
        * f
        + 3.333_333_117_4e-1)
        * f
        * z;
    let y = p - 2.121_944_4e-4 * e - 0.5 * z;
    f + y + 0.693_359_375 * e
}

/// Logistic function `1 / (1 + e^-x)`.
#[inline(always)]
pub fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + exp(-x.max(-40.0).min(40.0)))
}

/// Hyperbolic tangent.
#[inline(always)]
pub fn tanh(x: f32) -> f32 {
    let e = exp(2.0 * x.max(-10.0).min(10.0));
    (e - 1.0) / (e + 1.0)
}

/// Exponential integral `E1(v)` for `v > 0`.
///
/// Takes `ln(v)` and `e^-v` from the caller, which needs both anyway.
/// Abramowitz & Stegun 5.1.53 below 1 and 5.1.56 above; both branches are
/// evaluated and one is selected, keeping the function branch-free.
#[inline(always)]
pub fn expint_e1(v: f32, ln_v: f32, exp_neg_v: f32) -> f32 {
    let small = ((((1.078_57e-3 * v - 9.760_04e-3) * v + 5.519_968e-2) * v - 2.499_105_5e-1) * v
        + 9.999_919_3e-1)
        * v
        - 5.772_156_6e-1
        - ln_v;
    let num = (((v + 8.573_328_740_1) * v + 18.059_016_973_0) * v + 8.634_760_892_5) * v
        + 0.267_773_734_3;
    let den = (((v + 9.573_322_345_4) * v + 25.632_956_148_6) * v + 21.099_653_082_7) * v
        + 3.958_496_922_8;
    let large = exp_neg_v * num / (den * v);
    if v < 1.0 {
        small
    } else {
        large
    }
}

/// Convert decibels to a linear amplitude ratio.
#[inline]
pub fn db_to_amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Convert decibels to a linear power ratio.
#[inline]
pub fn db_to_power(db: f32) -> f32 {
    10f32.powf(db / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_is_accurate() {
        let mut worst = 0.0f64;
        let mut x = -87.0f32;
        while x <= 88.0 {
            let want = (x as f64).exp();
            let rel = ((exp(x) as f64 - want) / want).abs();
            worst = worst.max(rel);
            x += 0.0137;
        }
        assert!(worst < 3e-7, "worst relative error {worst}");
    }

    #[test]
    fn exp_handles_extremes() {
        assert!(exp(-1000.0) > 0.0 && exp(-1000.0) < 1e-37);
        assert!(exp(1000.0).is_finite() && exp(1000.0) > 1e38);
        assert!(exp(f32::NAN).is_finite());
        assert!((exp(0.0) - 1.0).abs() < 1e-7);
    }

    #[test]
    fn ln_is_accurate() {
        let mut worst = 0.0f64;
        let mut x = 1e-30f32;
        while x < 1e30 {
            let want = (x as f64).ln();
            let err = (ln(x) as f64 - want).abs() / want.abs().max(1.0);
            worst = worst.max(err);
            x *= 1.0173;
        }
        assert!(worst < 3e-7, "worst error {worst}");
        assert!(ln(1.0).abs() < 1e-7);
    }

    #[test]
    fn sigmoid_and_tanh_are_accurate() {
        let mut worst_s = 0.0f64;
        let mut worst_t = 0.0f64;
        let mut x = -50.0f32;
        while x <= 50.0 {
            let xs = x as f64;
            worst_s = worst_s.max((sigmoid(x) as f64 - 1.0 / (1.0 + (-xs).exp())).abs());
            worst_t = worst_t.max((tanh(x) as f64 - xs.tanh()).abs());
            x += 0.0071;
        }
        assert!(worst_s < 2e-7, "sigmoid error {worst_s}");
        assert!(worst_t < 4e-7, "tanh error {worst_t}");
        assert_eq!(tanh(0.0), 0.0);
        assert!(sigmoid(1e9) <= 1.0 && sigmoid(-1e9) >= 0.0);
    }

    /// Reference E1 by numerical integration of exp(-t)/t in log-space.
    fn e1_reference(v: f64) -> f64 {
        // Substitute t = v * e^u, integrate u over [0, U].
        let steps = 200_000;
        let upper = (60.0 / v).max(2.0).ln().max(1.0);
        let du = upper / steps as f64;
        let f = |u: f64| (-(v * u.exp())).exp();
        let mut acc = 0.5 * (f(0.0) + f(upper));
        for i in 1..steps {
            acc += f(i as f64 * du);
        }
        acc * du
    }

    #[test]
    fn expint_is_accurate() {
        for &v in &[
            1e-4f32, 1e-3, 0.01, 0.1, 0.3, 0.7, 0.999, 1.0, 1.5, 3.0, 7.0, 15.0, 40.0,
        ] {
            let got = expint_e1(v, ln(v), exp(-v)) as f64;
            let want = e1_reference(v as f64);
            assert!(
                (got - want).abs() <= 2e-5 * want.abs(),
                "E1({v}): {got} vs {want}"
            );
        }
    }
}
