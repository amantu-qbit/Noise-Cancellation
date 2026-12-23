//! Real FFT for the frame sizes of the engine.
//!
//! The engine runs a 20 ms window at every sample rate, which gives real
//! transforms of 160, 320, 480, 640, 896, 960 and so on points: none of them
//! a power of two. The transform here is built in three layers.
//!
//! 1. A real transform of `2h` points is computed with a complex transform
//!    of `h` points over the sequence `x[2j] + i x[2j+1]`, followed by a pass
//!    that separates the spectra of the even and the odd samples.
//! 2. Where `h` is a multiple of four, the complex transform is computed as
//!    four transforms of `h / 4` points side by side, one over every fourth
//!    point, and one last step that combines them. "Side by side" means the
//!    four transforms sit in the four lanes of a vector register (`V4` in
//!    `simd.rs`), so every operation of the small transform works on four
//!    values at once, whatever its radix.
//! 3. The small transform is a mixed-radix (2, 3, 4, 5, 7 and odd primes up
//!    to 31) decimation-in-time transform: the input is permuted into
//!    digit-reversed order as it is loaded, and butterfly passes run in place
//!    from the smallest blocks to the largest.
//!
//! Real and imaginary parts are kept in separate arrays throughout. Sizes
//! that are not a multiple of eight take the same code with one lane, which
//! costs them about three times as much per sample, and the primes from 11
//! up share a slower pass. The engine avoids both: where the window of a
//! sample rate has such a size (882 points at 44.1 kHz), it extends the
//! window with zeros to the next size that has neither
//! ([`transform_size`](crate::stft::transform_size)).
//!
//! Nothing here allocates after the plan is built; the caller lends the
//! scratch memory.

use crate::simd::V4;
use std::f64::consts::PI;

/// Largest prime radix handled by the generic butterfly.
const MAX_RADIX: usize = 31;
/// Transforms computed side by side.
const LANES: usize = 4;

/// A complex number in a table.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Complex {
    re: f32,
    im: f32,
}

fn unit(angle: f64) -> Complex {
    Complex {
        re: angle.cos() as f32,
        im: angle.sin() as f32,
    }
}

/// What the butterflies compute with: one float, or four side by side.
trait Lane: Copy {
    /// How one value lies in an array.
    type Stored: Copy;
    fn zero() -> Self;
    fn load(from: &Self::Stored) -> Self;
    fn store(self, to: &mut Self::Stored);
    fn add(self, o: Self) -> Self;
    fn sub(self, o: Self) -> Self;
    fn mul(self, o: Self) -> Self;
    fn scale(self, s: f32) -> Self;
}

impl Lane for f32 {
    type Stored = f32;
    #[inline(always)]
    fn zero() -> Self {
        0.0
    }
    #[inline(always)]
    fn load(from: &f32) -> Self {
        *from
    }
    #[inline(always)]
    fn store(self, to: &mut f32) {
        *to = self;
    }
    #[inline(always)]
    fn add(self, o: Self) -> Self {
        self + o
    }
    #[inline(always)]
    fn sub(self, o: Self) -> Self {
        self - o
    }
    #[inline(always)]
    fn mul(self, o: Self) -> Self {
        self * o
    }
    #[inline(always)]
    fn scale(self, s: f32) -> Self {
        self * s
    }
}

impl Lane for V4 {
    type Stored = [f32; LANES];
    #[inline(always)]
    fn zero() -> Self {
        V4::splat(0.0)
    }
    #[inline(always)]
    fn load(from: &[f32; LANES]) -> Self {
        V4::load(from)
    }
    #[inline(always)]
    fn store(self, to: &mut [f32; LANES]) {
        V4::store(self, to)
    }
    #[inline(always)]
    fn add(self, o: Self) -> Self {
        V4::add(self, o)
    }
    #[inline(always)]
    fn sub(self, o: Self) -> Self {
        V4::sub(self, o)
    }
    #[inline(always)]
    fn mul(self, o: Self) -> Self {
        V4::mul(self, o)
    }
    #[inline(always)]
    fn scale(self, s: f32) -> Self {
        V4::mul(self, V4::splat(s))
    }
}

/// A complex value, or four of them, with the parts held apart.
#[derive(Clone, Copy)]
struct C<E> {
    re: E,
    im: E,
}

impl<E: Lane> C<E> {
    #[inline(always)]
    fn add(self, o: Self) -> Self {
        C {
            re: self.re.add(o.re),
            im: self.im.add(o.im),
        }
    }

    #[inline(always)]
    fn sub(self, o: Self) -> Self {
        C {
            re: self.re.sub(o.re),
            im: self.im.sub(o.im),
        }
    }

    /// Multiply by a real number.
    #[inline(always)]
    fn scale(self, s: f32) -> Self {
        C {
            re: self.re.scale(s),
            im: self.im.scale(s),
        }
    }

    /// Multiply by a table entry.
    #[inline(always)]
    fn rotate(self, w: Complex) -> Self {
        C {
            re: self.re.scale(w.re).sub(self.im.scale(w.im)),
            im: self.re.scale(w.im).add(self.im.scale(w.re)),
        }
    }

    /// Multiply lane by lane.
    #[inline(always)]
    fn times(self, w: Self) -> Self {
        C {
            re: self.re.mul(w.re).sub(self.im.mul(w.im)),
            im: self.re.mul(w.im).add(self.im.mul(w.re)),
        }
    }
}

#[inline(always)]
fn get<E: Lane>(re: &[E::Stored], im: &[E::Stored], i: usize) -> C<E> {
    C {
        re: E::load(&re[i]),
        im: E::load(&im[i]),
    }
}

#[inline(always)]
fn put<E: Lane>(re: &mut [E::Stored], im: &mut [E::Stored], i: usize, v: C<E>) {
    v.re.store(&mut re[i]);
    v.im.store(&mut im[i]);
}

#[inline(always)]
fn butterfly3<E: Lane>(a: C<E>, t1: C<E>, t2: C<E>) -> [C<E>; 3] {
    const S: f32 = 0.866_025_4; // sin(2*pi/3)
    let s = t1.add(t2);
    let d = t1.sub(t2);
    let base = C {
        re: a.re.sub(s.re.scale(0.5)),
        im: a.im.sub(s.im.scale(0.5)),
    };
    [
        a.add(s),
        C {
            re: base.re.add(d.im.scale(S)),
            im: base.im.sub(d.re.scale(S)),
        },
        C {
            re: base.re.sub(d.im.scale(S)),
            im: base.im.add(d.re.scale(S)),
        },
    ]
}

#[inline(always)]
fn butterfly4<E: Lane>(a: C<E>, t1: C<E>, t2: C<E>, t3: C<E>) -> [C<E>; 4] {
    let s0 = a.add(t2);
    let s1 = a.sub(t2);
    let s2 = t1.add(t3);
    let s3 = t1.sub(t3);
    [
        s0.add(s2),
        C {
            re: s1.re.add(s3.im),
            im: s1.im.sub(s3.re),
        },
        s0.sub(s2),
        C {
            re: s1.re.sub(s3.im),
            im: s1.im.add(s3.re),
        },
    ]
}

#[inline(always)]
fn butterfly5<E: Lane>(a: C<E>, t1: C<E>, t2: C<E>, t3: C<E>, t4: C<E>) -> [C<E>; 5] {
    const C1: f32 = 0.309_017; // cos(2*pi/5)
    const S1: f32 = 0.951_056_52; // sin(2*pi/5)
    const C2: f32 = -0.809_017; // cos(4*pi/5)
    const S2: f32 = 0.587_785_25; // sin(4*pi/5)
    let p1 = t1.add(t4);
    let m1 = t1.sub(t4);
    let p2 = t2.add(t3);
    let m2 = t2.sub(t3);
    // Outputs 1 and 4.
    let br = a.re.add(p1.re.scale(C1)).add(p2.re.scale(C2));
    let bi = a.im.add(p1.im.scale(C1)).add(p2.im.scale(C2));
    let ur = m1.re.scale(S1).add(m2.re.scale(S2));
    let ui = m1.im.scale(S1).add(m2.im.scale(S2));
    // Outputs 2 and 3.
    let cr = a.re.add(p1.re.scale(C2)).add(p2.re.scale(C1));
    let ci = a.im.add(p1.im.scale(C2)).add(p2.im.scale(C1));
    let vr = m1.re.scale(S2).sub(m2.re.scale(S1));
    let vi = m1.im.scale(S2).sub(m2.im.scale(S1));
    [
        a.add(p1).add(p2),
        C {
            re: br.add(ui),
            im: bi.sub(ur),
        },
        C {
            re: cr.add(vi),
            im: ci.sub(vr),
        },
        C {
            re: cr.sub(vi),
            im: ci.add(vr),
        },
        C {
            re: br.sub(ui),
            im: bi.add(ur),
        },
    ]
}

/// Points `r` and `7 - r` are taken as a pair: their sum only meets cosines
/// and their difference only sines.
#[inline(always)]
fn butterfly7<E: Lane>(a: C<E>, t: [C<E>; 6]) -> [C<E>; 7] {
    const C1: f32 = 0.623_489_8; // cos(2*pi/7)
    const S1: f32 = 0.781_831_5; // sin(2*pi/7)
    const C2: f32 = -0.222_520_93; // cos(4*pi/7)
    const S2: f32 = 0.974_927_9; // sin(4*pi/7)
    const C3: f32 = -0.900_968_87; // cos(6*pi/7)
    const S3: f32 = 0.433_883_74; // sin(6*pi/7)
    let [t1, t2, t3, t4, t5, t6] = t;
    let (p1, m1) = (t1.add(t6), t1.sub(t6));
    let (p2, m2) = (t2.add(t5), t2.sub(t5));
    let (p3, m3) = (t3.add(t4), t3.sub(t4));
    // Outputs `q` and `7 - q` are `b - i * u` and `b + i * u`.
    let pair = |b: C<E>, u: C<E>| {
        (
            C {
                re: b.re.add(u.im),
                im: b.im.sub(u.re),
            },
            C {
                re: b.re.sub(u.im),
                im: b.im.add(u.re),
            },
        )
    };
    let b = a.add(p1.scale(C1)).add(p2.scale(C2)).add(p3.scale(C3));
    let u = m1.scale(S1).add(m2.scale(S2)).add(m3.scale(S3));
    let (x1, x6) = pair(b, u);
    let b = a.add(p1.scale(C2)).add(p2.scale(C3)).add(p3.scale(C1));
    let u = m1.scale(S2).sub(m2.scale(S3)).sub(m3.scale(S1));
    let (x2, x5) = pair(b, u);
    let b = a.add(p1.scale(C3)).add(p2.scale(C1)).add(p3.scale(C2));
    let u = m1.scale(S3).sub(m2.scale(S1)).add(m3.scale(S2));
    let (x3, x4) = pair(b, u);
    [a.add(p1).add(p2).add(p3), x1, x2, x3, x4, x5, x6]
}

#[derive(Clone, Copy, Debug)]
struct Stage {
    radix: usize,
    /// Length of the transforms this stage combines.
    m: usize,
    /// Offset of this stage's twiddles: `m * (radix - 1)` entries laid out as
    /// `tw[j * (radix - 1) + (q - 1)] = exp(-2*pi*i * q * j / (m * radix))`.
    tw: usize,
    /// Offset of the `radix` roots of unity (radices without a pass of
    /// their own only).
    roots: usize,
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
    // Odd radices on the small blocks, radix 4 on the large ones.
    stages.extend(std::iter::repeat_n(2, twos));
    stages.extend(std::iter::repeat_n(4, fours));
    Some(stages)
}

/// Fill `perm[start..start + len]` with the source index of each slot for
/// the passes that remain in `radices` (applied last to first).
fn fill_perm(
    perm: &mut [u32],
    start: usize,
    len: usize,
    offset: usize,
    stride: usize,
    radices: &[usize],
) {
    match radices.split_last() {
        None => perm[start] = offset as u32,
        Some((&radix, rest)) => {
            let sub = len / radix;
            for q in 0..radix {
                fill_perm(
                    perm,
                    start + q * sub,
                    sub,
                    offset + q * stride,
                    stride * radix,
                    rest,
                );
            }
        }
    }
}

/// The butterfly passes of a complex transform of a fixed size, over data
/// that is already in permuted order.
#[derive(Clone, Debug)]
struct Passes {
    perm: Box<[u32]>,
    stages: Box<[Stage]>,
    twiddles: Box<[Complex]>,
}

impl Passes {
    fn new(n: usize) -> Option<Self> {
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
            if !matches!(radix, 2..=5 | 7) {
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
            perm: perm.into_boxed_slice(),
            stages: stages.into_boxed_slice(),
            twiddles: twiddles.into_boxed_slice(),
        })
    }

    /// Slot `i` of the permuted order holds input point `perm[i]`.
    #[inline(always)]
    fn perm(&self) -> &[u32] {
        &self.perm
    }

    /// `out[k] = sum_n in[n] * exp(-2*pi*i*n*k/N)`, in place. `spare_re` and
    /// `spare_im` lend room for one value per point of the largest radix.
    #[inline(always)]
    fn run<E: Lane>(
        &self,
        re: &mut [E::Stored],
        im: &mut [E::Stored],
        spare_re: &mut [E::Stored],
        spare_im: &mut [E::Stored],
    ) {
        let n = self.perm.len();
        let (re, im) = (&mut re[..n], &mut im[..n]);
        for st in self.stages.iter() {
            let (m, p) = (st.m, st.radix);
            let tw = &self.twiddles[st.tw..st.tw + m * (p - 1)];
            // A block of `p` transforms of `m` points becomes one of `p * m`.
            let blocks = re.chunks_exact_mut(p * m).zip(im.chunks_exact_mut(p * m));
            for (re, im) in blocks {
                match p {
                    2 => pass2::<E>(re, im, m, tw),
                    3 => pass3::<E>(re, im, m, tw),
                    4 => pass4::<E>(re, im, m, tw),
                    5 => pass5::<E>(re, im, m, tw),
                    7 => pass7::<E>(re, im, m, tw),
                    _ => {
                        let roots = &self.twiddles[st.roots..st.roots + p];
                        pass_any::<E>(re, im, m, tw, roots, spare_re, spare_im)
                    }
                }
            }
        }
    }
}

/// The value at `j`, turned by its twiddle. In the first pass (`plain`) every
/// twiddle is one.
#[inline(always)]
fn turned<E: Lane>(re: &[E::Stored], im: &[E::Stored], j: usize, w: Complex, plain: bool) -> C<E> {
    let x = get::<E>(re, im, j);
    if plain {
        x
    } else {
        x.rotate(w)
    }
}

/// One slice of `m` values for each of the `P` transforms a pass combines.
#[inline(always)]
fn parts<T, const P: usize>(x: &mut [T], m: usize) -> [&mut [T]; P] {
    let mut rest = x;
    std::array::from_fn(|_| {
        let (head, tail) = std::mem::take(&mut rest).split_at_mut(m);
        rest = tail;
        head
    })
}

#[inline(always)]
fn pass2<E: Lane>(re: &mut [E::Stored], im: &mut [E::Stored], m: usize, tw: &[Complex]) {
    let ([r0, r1], [i0, i1]) = (parts::<_, 2>(re, m), parts::<_, 2>(im, m));
    for (j, w) in tw.iter().enumerate().take(m) {
        let a = get::<E>(r0, i0, j);
        let t = turned::<E>(r1, i1, j, *w, m == 1);
        put(r0, i0, j, a.add(t));
        put(r1, i1, j, a.sub(t));
    }
}

#[inline(always)]
fn pass3<E: Lane>(re: &mut [E::Stored], im: &mut [E::Stored], m: usize, tw: &[Complex]) {
    let ([r0, r1, r2], [i0, i1, i2]) = (parts::<_, 3>(re, m), parts::<_, 3>(im, m));
    let (tw, _) = tw.as_chunks::<2>();
    for (j, w) in tw.iter().enumerate().take(m) {
        let plain = m == 1;
        let a = get::<E>(r0, i0, j);
        let t1 = turned::<E>(r1, i1, j, w[0], plain);
        let t2 = turned::<E>(r2, i2, j, w[1], plain);
        let [x0, x1, x2] = butterfly3(a, t1, t2);
        put(r0, i0, j, x0);
        put(r1, i1, j, x1);
        put(r2, i2, j, x2);
    }
}

#[inline(always)]
fn pass4<E: Lane>(re: &mut [E::Stored], im: &mut [E::Stored], m: usize, tw: &[Complex]) {
    let ([r0, r1, r2, r3], [i0, i1, i2, i3]) = (parts::<_, 4>(re, m), parts::<_, 4>(im, m));
    let (tw, _) = tw.as_chunks::<3>();
    for (j, w) in tw.iter().enumerate().take(m) {
        let plain = m == 1;
        let a = get::<E>(r0, i0, j);
        let t1 = turned::<E>(r1, i1, j, w[0], plain);
        let t2 = turned::<E>(r2, i2, j, w[1], plain);
        let t3 = turned::<E>(r3, i3, j, w[2], plain);
        let [x0, x1, x2, x3] = butterfly4(a, t1, t2, t3);
        put(r0, i0, j, x0);
        put(r1, i1, j, x1);
        put(r2, i2, j, x2);
        put(r3, i3, j, x3);
    }
}

#[inline(always)]
fn pass5<E: Lane>(re: &mut [E::Stored], im: &mut [E::Stored], m: usize, tw: &[Complex]) {
    let (r, i) = (parts::<_, 5>(re, m), parts::<_, 5>(im, m));
    let ([r0, r1, r2, r3, r4], [i0, i1, i2, i3, i4]) = (r, i);
    let (tw, _) = tw.as_chunks::<4>();
    for (j, w) in tw.iter().enumerate().take(m) {
        let plain = m == 1;
        let a = get::<E>(r0, i0, j);
        let t1 = turned::<E>(r1, i1, j, w[0], plain);
        let t2 = turned::<E>(r2, i2, j, w[1], plain);
        let t3 = turned::<E>(r3, i3, j, w[2], plain);
        let t4 = turned::<E>(r4, i4, j, w[3], plain);
        let [x0, x1, x2, x3, x4] = butterfly5(a, t1, t2, t3, t4);
        put(r0, i0, j, x0);
        put(r1, i1, j, x1);
        put(r2, i2, j, x2);
        put(r3, i3, j, x3);
        put(r4, i4, j, x4);
    }
}

#[inline(always)]
fn pass7<E: Lane>(re: &mut [E::Stored], im: &mut [E::Stored], m: usize, tw: &[Complex]) {
    let (r, i) = (parts::<_, 7>(re, m), parts::<_, 7>(im, m));
    let ([r0, r1, r2, r3, r4, r5, r6], [i0, i1, i2, i3, i4, i5, i6]) = (r, i);
    let (tw, _) = tw.as_chunks::<6>();
    for (j, w) in tw.iter().enumerate().take(m) {
        let plain = m == 1;
        let a = get::<E>(r0, i0, j);
        let t = [
            turned::<E>(r1, i1, j, w[0], plain),
            turned::<E>(r2, i2, j, w[1], plain),
            turned::<E>(r3, i3, j, w[2], plain),
            turned::<E>(r4, i4, j, w[3], plain),
            turned::<E>(r5, i5, j, w[4], plain),
            turned::<E>(r6, i6, j, w[5], plain),
        ];
        let [x0, x1, x2, x3, x4, x5, x6] = butterfly7(a, t);
        put(r0, i0, j, x0);
        put(r1, i1, j, x1);
        put(r2, i2, j, x2);
        put(r3, i3, j, x3);
        put(r4, i4, j, x4);
        put(r5, i5, j, x5);
        put(r6, i6, j, x6);
    }
}

/// A pass of any odd prime radix `p`. Points `r` and `p - r` of a block are
/// taken as a pair: their sum only meets cosines and their difference only
/// sines, which takes a quarter of the products that the definition does.
#[inline(always)]
fn pass_any<E: Lane>(
    re: &mut [E::Stored],
    im: &mut [E::Stored],
    m: usize,
    tw: &[Complex],
    roots: &[Complex],
    spare_re: &mut [E::Stored],
    spare_im: &mut [E::Stored],
) {
    let p = roots.len();
    let half = p / 2;
    let (tr, ti) = (&mut spare_re[..p], &mut spare_im[..p]);
    for j in 0..m {
        let tw = &tw[j * (p - 1)..(j + 1) * (p - 1)];
        let first = get::<E>(re, im, j);
        // Slot `r` gets the sum of points `r` and `p - r`, slot `p - r`
        // their difference.
        let mut total = first;
        for r in 1..=half {
            let a = turned::<E>(re, im, j + r * m, tw[r - 1], m == 1);
            let b = turned::<E>(re, im, j + (p - r) * m, tw[p - r - 1], m == 1);
            let sum = a.add(b);
            total = total.add(sum);
            put(tr, ti, r, sum);
            put(tr, ti, p - r, a.sub(b));
        }
        put(re, im, j, total);
        for q in 1..=half {
            // Outputs `q` and `p - q` are `even + i * odd` and
            // `even - i * odd`.
            let mut even = first;
            let mut odd = C {
                re: E::zero(),
                im: E::zero(),
            };
            let mut index = 0;
            for r in 1..=half {
                index += q;
                if index >= p {
                    index -= p;
                }
                let w = roots[index];
                even = even.add(get::<E>(tr, ti, r).scale(w.re));
                odd = odd.add(get::<E>(tr, ti, p - r).scale(w.im));
            }
            let low = C {
                re: even.re.sub(odd.im),
                im: even.im.add(odd.re),
            };
            let high = C {
                re: even.re.add(odd.im),
                im: even.im.sub(odd.re),
            };
            put(re, im, j + q * m, low);
            put(re, im, j + (p - q) * m, high);
        }
    }
}

/// Both parts with the lanes in reverse order.
#[inline(always)]
fn reversed(c: C<V4>) -> C<V4> {
    C {
        re: c.re.reversed(),
        im: c.im.reversed(),
    }
}

/// The spectrum of a real signal at bin `k`, from the half-size transform
/// `a = Z[k]`, its mirror `b = Z[h - k]` and `w = exp(-i*pi*k/h)`.
#[inline(always)]
fn fold<E: Lane>(a: C<E>, b: C<E>, w: C<E>) -> C<E> {
    // X[k] = E[k] + w * O[k], with E and O the spectra of the even and of
    // the odd samples.
    let er = a.re.add(b.re).scale(0.5);
    let ei = a.im.sub(b.im).scale(0.5);
    let or = a.im.add(b.im).scale(0.5);
    let oi = b.re.sub(a.re).scale(0.5);
    C {
        re: er.add(w.re.mul(or)).sub(w.im.mul(oi)),
        im: ei.add(w.re.mul(oi)).add(w.im.mul(or)),
    }
}

/// The inverse of [`fold`], scaled by `norm` and with the parts exchanged,
/// so that a forward transform of the result is the inverse transform.
#[inline(always)]
fn unfold<E: Lane>(a: C<E>, b: C<E>, w: C<E>, norm: f32) -> C<E> {
    let er = a.re.add(b.re);
    let ei = a.im.sub(b.im);
    let dr = a.re.sub(b.re);
    let di = a.im.add(b.im);
    // O = (dr + i*di) * conj(w), Z = E + i*O.
    let or = dr.mul(w.re).add(di.mul(w.im));
    let oi = di.mul(w.re).sub(dr.mul(w.im));
    C {
        re: ei.add(or).scale(norm),
        im: er.sub(oi).scale(norm),
    }
}

/// Real-to-complex FFT of an even length `n`, producing `n / 2 + 1` bins as
/// separate real and imaginary arrays.
#[derive(Clone, Debug)]
pub struct RealFft {
    n: usize,
    /// Half the length: the size of the complex transform.
    h: usize,
    /// Lanes the complex transform is split into: four or one.
    lanes: usize,
    /// Passes over `h / lanes` points.
    passes: Passes,
    /// `exp(-2*pi*i*l*k/h)` for point `k` of lane `l`, four per point.
    lane_re: Box<[f32]>,
    lane_im: Box<[f32]>,
    /// `exp(-2*pi*i*k/n)` for `k` in `0..h`.
    fold_re: Box<[f32]>,
    fold_im: Box<[f32]>,
}

impl RealFft {
    /// Build a plan for real input of even length `n`. Returns `None` when
    /// `n` is zero, odd, or has a prime factor above 31.
    pub fn new(n: usize) -> Option<Self> {
        if n == 0 || !n.is_multiple_of(2) {
            return None;
        }
        let h = n / 2;
        let lanes = if h.is_multiple_of(LANES) && h / LANES >= LANES {
            LANES
        } else {
            1
        };
        let m = h / lanes;
        let passes = Passes::new(m)?;
        let lane = |part: fn(Complex) -> f32| -> Box<[f32]> {
            if lanes == 1 {
                return Box::default();
            }
            (0..m)
                .flat_map(|k| (0..lanes).map(move |l| (k, l)))
                .map(|(k, l)| part(unit(-2.0 * PI * (l * k) as f64 / h as f64)))
                .collect()
        };
        let fold = |part: fn(Complex) -> f32| -> Box<[f32]> {
            (0..h)
                .map(|k| part(unit(-2.0 * PI * k as f64 / n as f64)))
                .collect()
        };
        Some(Self {
            n,
            h,
            lanes,
            lane_re: lane(|c| c.re),
            lane_im: lane(|c| c.im),
            fold_re: fold(|c| c.re),
            fold_im: fold(|c| c.im),
            passes,
        })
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
        self.h + 1
    }

    /// Floats of scratch memory that [`forward`](Self::forward) and
    /// [`inverse`](Self::inverse) need.
    #[inline(always)]
    pub fn scratch_len(&self) -> usize {
        Self::scratch_len_for(self.n)
    }

    /// The scratch memory a transform of `n` points needs, known without a
    /// plan: the half-size transform twice over, and room to read one vector
    /// past each of its two parts.
    pub const fn scratch_len_for(n: usize) -> usize {
        2 * n + 2 * LANES
    }

    /// Forward transform: `re[k] + i*im[k] = sum_n input[n] *
    /// exp(-2*pi*i*n*k/N)` for `k` in `0..=N/2`.
    ///
    /// # Panics
    /// If `input` does not hold `N` samples, `re` or `im` not `N/2 + 1`
    /// bins, or `scratch` fewer than [`scratch_len`](Self::scratch_len)
    /// floats.
    #[inline(always)]
    pub fn forward(&self, input: &[f32], re: &mut [f32], im: &mut [f32], scratch: &mut [f32]) {
        let h = self.h;
        assert_eq!(input.len(), self.n);
        assert_eq!(re.len(), h + 1);
        assert_eq!(im.len(), h + 1);
        let (work, rest) = scratch[..self.scratch_len()].split_at_mut(2 * h);
        let (wr, wi) = work.split_at_mut(h);

        if self.lanes == 1 {
            // z[j] = x[2j] + i*x[2j+1], loaded straight into permuted order.
            for (i, &p) in self.passes.perm().iter().enumerate() {
                wr[i] = input[2 * p as usize];
                wi[i] = input[2 * p as usize + 1];
            }
            let (spare_re, spare_im) = rest.split_at_mut(h);
            self.passes.run::<f32>(wr, wi, spare_re, spare_im);
            re[0] = wr[0] + wi[0];
            im[0] = 0.0;
            for k in 1..h {
                let a = get::<f32>(wr, wi, k);
                let b = get::<f32>(wr, wi, h - k);
                let w = get::<f32>(&self.fold_re, &self.fold_im, k);
                put(re, im, k, fold(a, b, w));
            }
            // The bin at half the sample rate: the even samples less the odd.
            re[h] = wr[0] - wi[0];
        } else {
            let m = h / LANES;
            // Lane `l` of vector `j` is point `4j + l`: eight samples in a
            // row give the real and the imaginary parts of one vector.
            let (wr, _) = wr.as_chunks_mut::<LANES>();
            let (wi, _) = wi.as_chunks_mut::<LANES>();
            let (samples, _) = input.as_chunks::<LANES>();
            let (samples, _) = samples.as_chunks::<2>();
            let slots = wr.iter_mut().zip(wi.iter_mut()).zip(self.passes.perm());
            for ((re, im), &p) in slots {
                let [first, second] = &samples[p as usize];
                let (even, odd) = V4::deinterleave(V4::load(first), V4::load(second));
                even.store(re);
                odd.store(im);
            }
            {
                let (spare, _) = rest.as_chunks_mut::<LANES>();
                let (spare_re, spare_im) = spare.split_at_mut(spare.len() / 2);
                self.passes.run::<V4>(wr, wi, spare_re, spare_im);
            }
            let (zr, zi) = rest.split_at_mut(h + LANES);
            self.combine(wr, wi, zr, zi);
            // Past the end the transform repeats, which the mirror of the
            // first bins reads.
            zr[h] = zr[0];
            zi[h] = zi[0];
            // Four bins at a time. Their mirrors Z[h - k] are the same
            // arrays read from the far end, one float further on.
            let (near_re, _) = zr[..h].as_chunks::<LANES>();
            let (near_im, _) = zi[..h].as_chunks::<LANES>();
            let (far_re, _) = zr[1..h + 1].as_chunks::<LANES>();
            let (far_im, _) = zi[1..h + 1].as_chunks::<LANES>();
            let (w_re, _) = self.fold_re.as_chunks::<LANES>();
            let (w_im, _) = self.fold_im.as_chunks::<LANES>();
            let (out_re, _) = re[..h].as_chunks_mut::<LANES>();
            let (out_im, _) = im[..h].as_chunks_mut::<LANES>();
            let (near_re, near_im) = (&near_re[..m], &near_im[..m]);
            let (far_re, far_im) = (&far_re[..m], &far_im[..m]);
            let (w_re, w_im) = (&w_re[..m], &w_im[..m]);
            let (out_re, out_im) = (&mut out_re[..m], &mut out_im[..m]);
            for c in 0..m {
                let a = get::<V4>(near_re, near_im, c);
                let b = reversed(get::<V4>(far_re, far_im, m - 1 - c));
                let w = get::<V4>(w_re, w_im, c);
                put(out_re, out_im, c, fold(a, b, w));
            }
            re[h] = zr[0] - zi[0];
        }
        im[h] = 0.0;
    }

    /// Inverse transform, normalised so that `inverse(forward(x)) == x`.
    ///
    /// # Panics
    /// As [`forward`](Self::forward).
    #[inline(always)]
    pub fn inverse(&self, re: &[f32], im: &[f32], output: &mut [f32], scratch: &mut [f32]) {
        let h = self.h;
        assert_eq!(re.len(), h + 1);
        assert_eq!(im.len(), h + 1);
        assert_eq!(output.len(), self.n);
        let (work, rest) = scratch[..self.scratch_len()].split_at_mut(2 * h);
        let (wr, wi) = work.split_at_mut(h);
        let norm = 0.5 / h as f32;

        if self.lanes == 1 {
            for (i, &p) in self.passes.perm().iter().enumerate() {
                let k = p as usize;
                let a = get::<f32>(re, im, k);
                let b = get::<f32>(re, im, h - k);
                let w = get::<f32>(&self.fold_re, &self.fold_im, k);
                put(wr, wi, i, unfold(a, b, w, norm));
            }
            let (spare_re, spare_im) = rest.split_at_mut(h);
            self.passes.run::<f32>(wr, wi, spare_re, spare_im);
            let (pairs, _) = output.as_chunks_mut::<2>();
            for ((pair, &r), &i) in pairs.iter_mut().zip(wr.iter()).zip(wi.iter()) {
                pair[0] = i;
                pair[1] = r;
            }
        } else {
            let m = h / LANES;
            let (wr, _) = wr.as_chunks_mut::<LANES>();
            let (wi, _) = wi.as_chunks_mut::<LANES>();
            {
                let (near_re, _) = re[..h].as_chunks::<LANES>();
                let (near_im, _) = im[..h].as_chunks::<LANES>();
                let (far_re, _) = re[1..h + 1].as_chunks::<LANES>();
                let (far_im, _) = im[1..h + 1].as_chunks::<LANES>();
                let (w_re, _) = self.fold_re.as_chunks::<LANES>();
                let (w_im, _) = self.fold_im.as_chunks::<LANES>();
                let (near_re, near_im) = (&near_re[..m], &near_im[..m]);
                let (far_re, far_im) = (&far_re[..m], &far_im[..m]);
                let (w_re, w_im) = (&w_re[..m], &w_im[..m]);
                let slots = wr.iter_mut().zip(wi.iter_mut()).zip(self.passes.perm());
                for ((re, im), &p) in slots {
                    // One check covers every array: they are all `m` long.
                    let c = (p as usize).min(m - 1);
                    let a = get::<V4>(near_re, near_im, c);
                    let b = reversed(get::<V4>(far_re, far_im, m - 1 - c));
                    let w = get::<V4>(w_re, w_im, c);
                    let z = unfold(a, b, w, norm);
                    z.re.store(re);
                    z.im.store(im);
                }
            }
            {
                let (spare, _) = rest.as_chunks_mut::<LANES>();
                let (spare_re, spare_im) = spare.split_at_mut(spare.len() / 2);
                self.passes.run::<V4>(wr, wi, spare_re, spare_im);
            }
            let (zr, zi) = rest.split_at_mut(h + LANES);
            self.combine(wr, wi, zr, zi);
            // The parts come out exchanged: the imaginary one holds the even
            // samples.
            let (zr, _) = zr[..h].as_chunks::<LANES>();
            let (zi, _) = zi[..h].as_chunks::<LANES>();
            let (samples, _) = output.as_chunks_mut::<LANES>();
            let (pairs, _) = samples.as_chunks_mut::<2>();
            for ((pair, r), i) in pairs.iter_mut().zip(zr).zip(zi) {
                let (first, second) = V4::interleave(V4::load(i), V4::load(r));
                let [low, high] = pair;
                first.store(low);
                second.store(high);
            }
        }
    }

    /// Combine the four side-by-side transforms of `m` points into the
    /// transform of `4m` points:
    /// `Z[k + m*q] = sum_l (A_l[k] * exp(-2*pi*i*l*k/h)) * exp(-2*pi*i*l*q/4)`.
    #[inline(always)]
    fn combine(&self, wr: &[[f32; LANES]], wi: &[[f32; LANES]], zr: &mut [f32], zi: &mut [f32]) {
        let m = self.h / LANES;
        let (tr, _) = self.lane_re.as_chunks::<LANES>();
        let (ti, _) = self.lane_im.as_chunks::<LANES>();
        let mut next = 0;
        while next < m {
            // Four points at a time; the last group steps back to stay
            // inside, and recomputes what the one before it already did.
            let k = next.min(m - LANES);
            let (wr, wi) = (&wr[k..k + LANES], &wi[k..k + LANES]);
            let (tr, ti) = (&tr[k..k + LANES], &ti[k..k + LANES]);
            let row = |r: usize| get::<V4>(wr, wi, r).times(get::<V4>(tr, ti, r));
            let rows = [row(0), row(1), row(2), row(3)];
            // After the transposition each vector holds one lane at four
            // points, and the transform across the lanes yields four
            // outputs that are neighbours in the result.
            let [r0, r1, r2, r3] = V4::transpose(rows.map(|c| c.re));
            let [i0, i1, i2, i3] = V4::transpose(rows.map(|c| c.im));
            let lane = |re, im| C::<V4> { re, im };
            let out = butterfly4(lane(r0, i0), lane(r1, i1), lane(r2, i2), lane(r3, i3));
            for (q, v) in out.into_iter().enumerate() {
                let at = q * m + k;
                v.re.store((&mut zr[at..at + LANES]).try_into().expect("four floats"));
                v.im.store((&mut zi[at..at + LANES]).try_into().expect("four floats"));
            }
            next += LANES;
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

    /// Real sizes of the engine (8 kHz to 192 kHz), sizes that take one lane
    /// and sizes with large prime factors, in one lane and in four.
    const SIZES: [usize; 30] = [
        2, 4, 6, 14, 16, 24, 30, 32, 40, 56, 62, 126, 128, 160, 176, 224, 240, 248, 320, 480, 640,
        882, 960, 1024, 1232, 1764, 1920, 2400, 3528, 3840,
    ];

    fn naive(x: &[f32]) -> Vec<(f64, f64)> {
        let n = x.len();
        (0..=n / 2)
            .map(|k| {
                let mut acc = (0.0f64, 0.0f64);
                for (i, &v) in x.iter().enumerate() {
                    let a = -2.0 * PI * ((i * k) % n) as f64 / n as f64;
                    acc.0 += v as f64 * a.cos();
                    acc.1 += v as f64 * a.sin();
                }
                acc
            })
            .collect()
    }

    #[test]
    fn matches_the_definition_at_every_size() {
        let mut seed = 7;
        for n in SIZES {
            let fft = RealFft::new(n).unwrap();
            assert_eq!((fft.len(), fft.bins()), (n, n / 2 + 1));
            let x: Vec<f32> = (0..n).map(|_| lcg(&mut seed)).collect();
            let mut re = vec![0.0; n / 2 + 1];
            let mut im = vec![0.0; n / 2 + 1];
            let mut scratch = vec![f32::NAN; fft.scratch_len()];
            fft.forward(&x, &mut re, &mut im, &mut scratch);
            let want = naive(&x);
            let tolerance = 2e-6 * n as f64;
            for (k, &(wr, wi)) in want.iter().enumerate() {
                assert!(
                    (re[k] as f64 - wr).abs() < tolerance && (im[k] as f64 - wi).abs() < tolerance,
                    "n={n} bin {k}: got ({}, {}), want ({wr}, {wi})",
                    re[k],
                    im[k]
                );
            }
        }
    }

    #[test]
    fn the_inverse_undoes_the_forward_transform() {
        let mut seed = 99;
        for n in SIZES {
            let fft = RealFft::new(n).unwrap();
            let x: Vec<f32> = (0..n).map(|_| lcg(&mut seed)).collect();
            let mut re = vec![0.0; n / 2 + 1];
            let mut im = vec![0.0; n / 2 + 1];
            let mut scratch = vec![f32::NAN; fft.scratch_len()];
            fft.forward(&x, &mut re, &mut im, &mut scratch);
            let mut back = vec![0.0; n];
            scratch.fill(f32::NAN);
            fft.inverse(&re, &im, &mut back, &mut scratch);
            for (i, (a, b)) in x.iter().zip(&back).enumerate() {
                assert!((a - b).abs() < 2e-5, "n={n} sample {i}: {a} became {b}");
            }
        }
    }

    #[test]
    fn a_sine_peaks_at_its_bin() {
        for n in [160usize, 320, 882, 960] {
            let fft = RealFft::new(n).unwrap();
            let bin = 7;
            let x: Vec<f32> = (0..n)
                .map(|i| (2.0 * PI * (bin * i) as f64 / n as f64).cos() as f32)
                .collect();
            let mut re = vec![0.0; n / 2 + 1];
            let mut im = vec![0.0; n / 2 + 1];
            let mut scratch = vec![0.0; fft.scratch_len()];
            fft.forward(&x, &mut re, &mut im, &mut scratch);
            for k in 0..=n / 2 {
                let magnitude = (re[k] * re[k] + im[k] * im[k]).sqrt();
                let want = if k == bin { n as f32 / 2.0 } else { 0.0 };
                assert!(
                    (magnitude - want).abs() < 1e-3 * n as f32,
                    "n={n} bin {k}: {magnitude}"
                );
            }
        }
    }

    #[test]
    fn rejects_unsupported_sizes() {
        assert!(RealFft::new(0).is_none());
        assert!(RealFft::new(321).is_none());
        // 2 * 37: a prime factor that is too large.
        assert!(RealFft::new(74).is_none());
        assert!(RealFft::new(16 * 37).is_none());
    }

    #[test]
    fn four_lanes_are_used_where_the_size_allows() {
        let cases = [
            (160, 4),
            (320, 4),
            (960, 4),
            (32, 4),
            (40, 4),
            (882, 1),
            (126, 1),
            (24, 1),
            (16, 1),
        ];
        for (n, lanes) in cases {
            assert_eq!(RealFft::new(n).unwrap().lanes, lanes, "n={n}");
        }
    }
}
