//! Mixed-radix complex FFT and an even-length real FFT built on top of it.
//!
//! The engine runs a 20 ms window at every supported sample rate, which gives
//! transform sizes such as 160, 320, 480, 640, 882 and 960. None of those are
//! powers of two, so this is a general mixed-radix (2, 3, 4, 5 and small odd
//! primes) decimation-in-time transform:
//!
//! 1. the input is permuted into "digit-reversed" order while it is copied
//!    into the work buffer, then
//! 2. butterfly passes run in place from the smallest blocks to the largest,
//!    each pass reading one contiguous, precomputed twiddle table.
//!
//! Nothing here allocates after the plan is built.

use std::f64::consts::PI;
use std::ops::{Add, Mul, Sub};

/// Largest prime radix handled by the generic butterfly.
const MAX_RADIX: usize = 31;

/// A single-precision complex number.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Complex {
    pub re: f32,
    pub im: f32,
}

impl Complex {
    pub const ZERO: Complex = Complex { re: 0.0, im: 0.0 };

    #[inline(always)]
    pub const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    /// Squared magnitude.
    #[inline(always)]
    pub fn norm_sqr(self) -> f32 {
        self.re * self.re + self.im * self.im
    }

    /// Multiply by a real scalar.
    #[inline(always)]
    pub fn scale(self, s: f32) -> Self {
        Self::new(self.re * s, self.im * s)
    }
}

impl Add for Complex {
    type Output = Complex;
    #[inline(always)]
    fn add(self, o: Complex) -> Complex {
        Complex::new(self.re + o.re, self.im + o.im)
    }
}

impl Sub for Complex {
    type Output = Complex;
    #[inline(always)]
    fn sub(self, o: Complex) -> Complex {
        Complex::new(self.re - o.re, self.im - o.im)
    }
}

impl Mul for Complex {
    type Output = Complex;
    #[inline(always)]
    fn mul(self, o: Complex) -> Complex {
        Complex::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }
}

#[derive(Clone, Copy, Debug)]
struct Stage {
    radix: usize,
    /// Length of the sub-transforms this stage combines.
    m: usize,
    /// Offset of this stage's twiddles: `m * (radix - 1)` entries laid out as
    /// `tw[j * (radix - 1) + (q - 1)] = exp(-2*pi*i * q * j / (m * radix))`.
    tw: usize,
    /// Offset of the `radix` roots of unity (generic radix only).
    roots: usize,
}

/// A forward complex FFT plan of a fixed size.
#[derive(Clone, Debug)]
pub struct Fft {
    n: usize,
    perm: Box<[u32]>,
    stages: Box<[Stage]>,
    twiddles: Box<[Complex]>,
}

/// Radices in the order the passes are applied (smallest blocks first).
fn factorize(mut n: usize) -> Option<Vec<usize>> {
    if n == 0 {
        return None;
    }
    let mut fours = 0;
    let mut twos = 0;
    while n.is_multiple_of(4) {
        fours += 1;
        n /= 4;
    }
    while n.is_multiple_of(2) {
        twos += 1;
        n /= 2;
    }
    let mut stages = Vec::new();
    let mut p = 3;
    while n > 1 {
        if p > MAX_RADIX {
            return None;
        }
        while n.is_multiple_of(p) {
            stages.push(p);
            n /= p;
        }
        p += 2;
    }
    // Odd radices on the small blocks, radix 4 on the large ones, where the
    // long inner loops pay off most.
    stages.extend(std::iter::repeat_n(2, twos));
    stages.extend(std::iter::repeat_n(4, fours));
    Some(stages)
}

fn fill_perm(
    perm: &mut [u32],
    out_off: usize,
    len: usize,
    in_off: usize,
    in_stride: usize,
    radices: &[usize],
) {
    match radices.split_last() {
        None => perm[out_off] = in_off as u32,
        Some((&p, rest)) => {
            let m = len / p;
            for q in 0..p {
                fill_perm(
                    perm,
                    out_off + q * m,
                    m,
                    in_off + q * in_stride,
                    in_stride * p,
                    rest,
                );
            }
        }
    }
}

fn unit(angle: f64) -> Complex {
    Complex::new(angle.cos() as f32, angle.sin() as f32)
}

impl Fft {
    /// Build a plan for `n` points. Returns `None` when `n` is zero or has a
    /// prime factor above 31.
    pub fn new(n: usize) -> Option<Self> {
        let radices = factorize(n)?;
        let mut perm = vec![0u32; n];
        fill_perm(&mut perm, 0, n, 0, 1, &radices);

        let mut stages = Vec::with_capacity(radices.len());
        let mut twiddles = Vec::new();
        let mut m = 1usize;
        for &radix in &radices {
            let tw = twiddles.len();
            let span = (m * radix) as f64;
            for j in 0..m {
                for q in 1..radix {
                    twiddles.push(unit(-2.0 * PI * (q * j) as f64 / span));
                }
            }
            let roots = twiddles.len();
            if !matches!(radix, 2..=5) {
                for k in 0..radix {
                    twiddles.push(unit(-2.0 * PI * k as f64 / radix as f64));
                }
            }
            stages.push(Stage {
                radix,
                m,
                tw,
                roots,
            });
            m *= radix;
        }

        Some(Self {
            n,
            perm: perm.into_boxed_slice(),
            stages: stages.into_boxed_slice(),
            twiddles: twiddles.into_boxed_slice(),
        })
    }

    /// Transform size.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.n
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Input permutation: the passes expect `work[i] = input[perm[i]]`.
    #[inline(always)]
    pub fn perm(&self) -> &[u32] {
        &self.perm
    }

    /// Forward transform, `output[k] = sum_n input[n] * exp(-2*pi*i*n*k/N)`.
    #[inline(always)]
    pub fn forward(&self, input: &[Complex], output: &mut [Complex]) {
        assert_eq!(input.len(), self.n);
        assert_eq!(output.len(), self.n);
        for (o, &p) in output.iter_mut().zip(self.perm.iter()) {
            *o = input[p as usize];
        }
        self.passes(output);
    }

    /// Unnormalised inverse transform,
    /// `output[n] = sum_k input[k] * exp(+2*pi*i*n*k/N)`.
    #[inline(always)]
    pub fn inverse(&self, input: &[Complex], output: &mut [Complex]) {
        assert_eq!(input.len(), self.n);
        assert_eq!(output.len(), self.n);
        // ifft(x) = swap(fft(swap(x))), where swap exchanges re and im.
        for (o, &p) in output.iter_mut().zip(self.perm.iter()) {
            let v = input[p as usize];
            *o = Complex::new(v.im, v.re);
        }
        self.passes(output);
        for o in output.iter_mut() {
            *o = Complex::new(o.im, o.re);
        }
    }

    /// Run the butterfly passes in place over data already in permuted order.
    #[inline(always)]
    pub fn passes(&self, data: &mut [Complex]) {
        debug_assert_eq!(data.len(), self.n);
        for st in self.stages.iter() {
            let tw = &self.twiddles[st.tw..st.tw + st.m * (st.radix - 1)];
            match st.radix {
                2 => pass2(data, st.m, tw),
                3 => pass3(data, st.m, tw),
                4 => pass4(data, st.m, tw),
                5 => pass5(data, st.m, tw),
                p => {
                    let roots = &self.twiddles[st.roots..st.roots + p];
                    pass_generic(data, st.m, p, tw, roots)
                }
            }
        }
    }
}

#[inline(always)]
fn pass2(data: &mut [Complex], m: usize, tw: &[Complex]) {
    for block in data.chunks_exact_mut(2 * m) {
        let (a0, a1) = block.split_at_mut(m);
        for ((x0, x1), &w) in a0.iter_mut().zip(a1.iter_mut()).zip(tw.iter()) {
            let t = *x1 * w;
            let a = *x0;
            *x0 = a + t;
            *x1 = a - t;
        }
    }
}

#[inline(always)]
fn pass3(data: &mut [Complex], m: usize, tw: &[Complex]) {
    const C: f32 = 0.866_025_4; // sqrt(3)/2
    for block in data.chunks_exact_mut(3 * m) {
        let (a0, rest) = block.split_at_mut(m);
        let (a1, a2) = rest.split_at_mut(m);
        for (((x0, x1), x2), w) in a0
            .iter_mut()
            .zip(a1.iter_mut())
            .zip(a2.iter_mut())
            .zip(tw.chunks_exact(2))
        {
            let t1 = *x1 * w[0];
            let t2 = *x2 * w[1];
            let s = t1 + t2;
            let d = t1 - t2;
            let a = *x0;
            let base = Complex::new(a.re - 0.5 * s.re, a.im - 0.5 * s.im);
            *x0 = a + s;
            *x1 = Complex::new(base.re + C * d.im, base.im - C * d.re);
            *x2 = Complex::new(base.re - C * d.im, base.im + C * d.re);
        }
    }
}

#[inline(always)]
fn pass4(data: &mut [Complex], m: usize, tw: &[Complex]) {
    for block in data.chunks_exact_mut(4 * m) {
        let (a0, rest) = block.split_at_mut(m);
        let (a1, rest) = rest.split_at_mut(m);
        let (a2, a3) = rest.split_at_mut(m);
        for ((((x0, x1), x2), x3), w) in a0
            .iter_mut()
            .zip(a1.iter_mut())
            .zip(a2.iter_mut())
            .zip(a3.iter_mut())
            .zip(tw.chunks_exact(3))
        {
            let t1 = *x1 * w[0];
            let t2 = *x2 * w[1];
            let t3 = *x3 * w[2];
            let a = *x0;
            let s0 = a + t2;
            let s1 = a - t2;
            let s2 = t1 + t3;
            let s3 = t1 - t3;
            *x0 = s0 + s2;
            *x1 = Complex::new(s1.re + s3.im, s1.im - s3.re);
            *x2 = s0 - s2;
            *x3 = Complex::new(s1.re - s3.im, s1.im + s3.re);
        }
    }
}

#[inline(always)]
fn pass5(data: &mut [Complex], m: usize, tw: &[Complex]) {
    const C1: f32 = 0.309_017; // cos(2*pi/5)
    const S1: f32 = 0.951_056_5; // sin(2*pi/5)
    const C2: f32 = -0.809_017; // cos(4*pi/5)
    const S2: f32 = 0.587_785_25; // sin(4*pi/5)
    for block in data.chunks_exact_mut(5 * m) {
        let (a0, rest) = block.split_at_mut(m);
        let (a1, rest) = rest.split_at_mut(m);
        let (a2, rest) = rest.split_at_mut(m);
        let (a3, a4) = rest.split_at_mut(m);
        for (((((x0, x1), x2), x3), x4), w) in a0
            .iter_mut()
            .zip(a1.iter_mut())
            .zip(a2.iter_mut())
            .zip(a3.iter_mut())
            .zip(a4.iter_mut())
            .zip(tw.chunks_exact(4))
        {
            let t1 = *x1 * w[0];
            let t2 = *x2 * w[1];
            let t3 = *x3 * w[2];
            let t4 = *x4 * w[3];
            let p1 = t1 + t4;
            let m1 = t1 - t4;
            let p2 = t2 + t3;
            let m2 = t2 - t3;
            let a = *x0;
            *x0 = a + p1 + p2;
            // Outputs 1 and 4.
            let br = a.re + C1 * p1.re + C2 * p2.re;
            let bi = a.im + C1 * p1.im + C2 * p2.im;
            let ur = S1 * m1.re + S2 * m2.re;
            let ui = S1 * m1.im + S2 * m2.im;
            *x1 = Complex::new(br + ui, bi - ur);
            *x4 = Complex::new(br - ui, bi + ur);
            // Outputs 2 and 3.
            let br = a.re + C2 * p1.re + C1 * p2.re;
            let bi = a.im + C2 * p1.im + C1 * p2.im;
            let ur = S2 * m1.re - S1 * m2.re;
            let ui = S2 * m1.im - S1 * m2.im;
            *x2 = Complex::new(br + ui, bi - ur);
            *x3 = Complex::new(br - ui, bi + ur);
        }
    }
}

#[inline(always)]
fn pass_generic(data: &mut [Complex], m: usize, p: usize, tw: &[Complex], roots: &[Complex]) {
    debug_assert!(p <= MAX_RADIX);
    let mut t = [Complex::ZERO; MAX_RADIX];
    for block in data.chunks_exact_mut(p * m) {
        for j in 0..m {
            t[0] = block[j];
            let w = &tw[j * (p - 1)..(j + 1) * (p - 1)];
            for q in 1..p {
                t[q] = block[j + q * m] * w[q - 1];
            }
            for r in 0..p {
                let mut acc = t[0];
                let mut idx = 0;
                for &tq in &t[1..p] {
                    idx += r;
                    if idx >= p {
                        idx -= p;
                    }
                    acc = acc + tq * roots[idx];
                }
                block[j + r * m] = acc;
            }
        }
    }
}

/// Real-to-complex FFT of an even length `n`, producing `n / 2 + 1` bins.
///
/// Implemented with a complex FFT of half the size.
#[derive(Clone, Debug)]
pub struct RealFft {
    n: usize,
    half: Fft,
    /// `exp(-2*pi*i*k/n)` for `k` in `0..=n/2`.
    tw: Box<[Complex]>,
}

impl RealFft {
    /// Build a plan for real input of even length `n`.
    pub fn new(n: usize) -> Option<Self> {
        if n == 0 || !n.is_multiple_of(2) {
            return None;
        }
        let half = Fft::new(n / 2)?;
        let tw = (0..=n / 2)
            .map(|k| unit(-2.0 * PI * k as f64 / n as f64))
            .collect();
        Some(Self { n, half, tw })
    }

    /// Length of the real signal.
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.n
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Number of spectrum bins, `n / 2 + 1`.
    #[inline(always)]
    pub fn bins(&self) -> usize {
        self.n / 2 + 1
    }

    /// Forward transform: `spectrum[k] = sum_n input[n] * exp(-2*pi*i*n*k/N)`
    /// for `k` in `0..=N/2`. `scratch` must hold `N/2` elements.
    #[inline(always)]
    pub fn forward(&self, input: &[f32], spectrum: &mut [Complex], scratch: &mut [Complex]) {
        let h = self.n / 2;
        assert_eq!(input.len(), self.n);
        assert_eq!(spectrum.len(), h + 1);
        assert_eq!(scratch.len(), h);

        // z[m] = x[2m] + i*x[2m+1], loaded straight into permuted order.
        for (s, &p) in scratch.iter_mut().zip(self.half.perm().iter()) {
            let p = p as usize * 2;
            *s = Complex::new(input[p], input[p + 1]);
        }
        self.half.passes(scratch);

        // X[k] = E[k] + w^k * O[k] with E, O the spectra of the even and odd
        // samples, recovered from Z[k] and conj(Z[h-k]).
        let z0 = scratch[0];
        spectrum[0] = Complex::new(z0.re + z0.im, 0.0);
        spectrum[h] = Complex::new(z0.re - z0.im, 0.0);
        for k in 1..h {
            let a = scratch[k];
            let b = scratch[h - k];
            let w = self.tw[k];
            let er = 0.5 * (a.re + b.re);
            let ei = 0.5 * (a.im - b.im);
            let or = 0.5 * (a.im + b.im);
            let oi = 0.5 * (b.re - a.re);
            spectrum[k] = Complex::new(er + w.re * or - w.im * oi, ei + w.re * oi + w.im * or);
        }
    }

    /// Inverse transform, normalised so that `inverse(forward(x)) == x`.
    /// `scratch` must hold `N/2` elements.
    #[inline(always)]
    pub fn inverse(&self, spectrum: &[Complex], output: &mut [f32], scratch: &mut [Complex]) {
        let h = self.n / 2;
        assert_eq!(spectrum.len(), h + 1);
        assert_eq!(output.len(), self.n);
        assert_eq!(scratch.len(), h);

        // Z[k] = E[k] + i*O[k]; the swapped value (im, re) is stored so that a
        // forward pass performs the inverse transform.
        let norm = 0.5 / h as f32;
        for (s, &p) in scratch.iter_mut().zip(self.half.perm().iter()) {
            let k = p as usize;
            let a = spectrum[k];
            let b = spectrum[h - k];
            let w = self.tw[k];
            let er = a.re + b.re;
            let ei = a.im - b.im;
            let dr = a.re - b.re;
            let di = a.im + b.im;
            // O = (dr + i*di) * conj(w)
            let or = dr * w.re + di * w.im;
            let oi = di * w.re - dr * w.im;
            // Z = E + i*O = (er - oi) + i*(ei + or), stored swapped.
            *s = Complex::new((ei + or) * norm, (er - oi) * norm);
        }
        self.half.passes(scratch);
        for (pair, z) in output.chunks_exact_mut(2).zip(scratch.iter()) {
            pair[0] = z.im;
            pair[1] = z.re;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(seed: &mut u64) -> f32 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((*seed >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }

    fn naive_dft(x: &[(f64, f64)], sign: f64) -> Vec<(f64, f64)> {
        let n = x.len();
        (0..n)
            .map(|k| {
                let mut acc = (0.0, 0.0);
                for (i, &(re, im)) in x.iter().enumerate() {
                    let a = sign * 2.0 * PI * ((i * k) % n) as f64 / n as f64;
                    let (s, c) = a.sin_cos();
                    acc.0 += re * c - im * s;
                    acc.1 += re * s + im * c;
                }
                acc
            })
            .collect()
    }

    #[test]
    fn complex_fft_matches_naive_dft() {
        let sizes = [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 15, 16, 20, 21, 25, 27, 30, 32, 35, 49, 60, 64,
            80, 100, 120, 121, 160, 169, 240, 320, 441, 480,
        ];
        let mut seed = 7;
        for &n in &sizes {
            let fft = Fft::new(n).unwrap();
            let x: Vec<Complex> = (0..n)
                .map(|_| Complex::new(lcg(&mut seed), lcg(&mut seed)))
                .collect();
            let x64: Vec<(f64, f64)> = x.iter().map(|c| (c.re as f64, c.im as f64)).collect();
            let mut y = vec![Complex::ZERO; n];

            fft.forward(&x, &mut y);
            let want = naive_dft(&x64, -1.0);
            let tol = 2e-5 * (n as f64).sqrt().max(1.0);
            for (k, (got, want)) in y.iter().zip(want.iter()).enumerate() {
                assert!(
                    (got.re as f64 - want.0).abs() < tol && (got.im as f64 - want.1).abs() < tol,
                    "forward n={n} k={k}: got {got:?}, want {want:?}"
                );
            }

            fft.inverse(&x, &mut y);
            let want = naive_dft(&x64, 1.0);
            for (k, (got, want)) in y.iter().zip(want.iter()).enumerate() {
                assert!(
                    (got.re as f64 - want.0).abs() < tol && (got.im as f64 - want.1).abs() < tol,
                    "inverse n={n} k={k}: got {got:?}, want {want:?}"
                );
            }
        }
    }

    #[test]
    fn rejects_unsupported_sizes() {
        assert!(Fft::new(0).is_none());
        assert!(Fft::new(37).is_none());
        assert!(Fft::new(2 * 41).is_none());
        assert!(RealFft::new(0).is_none());
        assert!(RealFft::new(161).is_none());
    }

    #[test]
    fn real_fft_matches_naive_dft() {
        let sizes = [
            2, 4, 6, 8, 10, 14, 16, 30, 160, 320, 480, 640, 882, 960, 1764, 1920,
        ];
        let mut seed = 99;
        for &n in &sizes {
            let rfft = RealFft::new(n).unwrap();
            let h = n / 2;
            let x: Vec<f32> = (0..n).map(|_| lcg(&mut seed)).collect();
            let x64: Vec<(f64, f64)> = x.iter().map(|&v| (v as f64, 0.0)).collect();
            let mut spec = vec![Complex::ZERO; h + 1];
            let mut scratch = vec![Complex::ZERO; h];
            rfft.forward(&x, &mut spec, &mut scratch);

            let want = naive_dft(&x64, -1.0);
            let tol = 3e-5 * (n as f64).sqrt();
            for k in 0..=h {
                assert!(
                    (spec[k].re as f64 - want[k].0).abs() < tol
                        && (spec[k].im as f64 - want[k].1).abs() < tol,
                    "n={n} k={k}: got {:?}, want {:?}",
                    spec[k],
                    want[k]
                );
            }

            let mut back = vec![0.0f32; n];
            rfft.inverse(&spec, &mut back, &mut scratch);
            for (i, (a, b)) in x.iter().zip(back.iter()).enumerate() {
                assert!((a - b).abs() < 2e-5, "roundtrip n={n} i={i}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn real_fft_of_a_sine_peaks_at_its_bin() {
        let n = 320;
        let rfft = RealFft::new(n).unwrap();
        let bin = 20;
        let x: Vec<f32> = (0..n)
            .map(|i| (2.0 * PI * bin as f64 * i as f64 / n as f64).cos() as f32)
            .collect();
        let mut spec = vec![Complex::ZERO; n / 2 + 1];
        let mut scratch = vec![Complex::ZERO; n / 2];
        rfft.forward(&x, &mut spec, &mut scratch);
        for (k, c) in spec.iter().enumerate() {
            let mag = c.norm_sqr().sqrt();
            if k == bin {
                assert!((mag - n as f32 / 2.0).abs() < 1e-2, "peak {mag}");
            } else {
                assert!(mag < 1e-2, "leak at {k}: {mag}");
            }
        }
    }
}
