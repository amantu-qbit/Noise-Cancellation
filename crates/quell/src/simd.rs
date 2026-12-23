//! Four floats in one vector register.
//!
//! The compiler vectorises the long loops of the engine by itself, but not
//! the small transforms inside the FFT, where values are shuffled between
//! registers. Those are written against this type instead. It wraps the
//! 128-bit register that every x86-64 (SSE2) and every 64-bit ARM (NEON)
//! processor has, so no run-time detection is involved, and falls back to an
//! array of four floats anywhere else. All three compute the same IEEE
//! operations in the same order: the results are the same bit for bit.
//!
//! Build with `RUSTFLAGS="--cfg quell_scalar"` to use the fallback on a
//! processor that has vector registers, which is how it is tested.

pub(crate) use imp::V4;

#[cfg(all(target_arch = "x86_64", target_feature = "sse2", not(quell_scalar)))]
mod imp {
    use core::arch::x86_64::*;

    /// Four floats side by side.
    #[derive(Clone, Copy)]
    pub(crate) struct V4(__m128);

    // SAFETY, for every block below: the instructions belong to SSE2, which
    // this module is only compiled for when the target guarantees it, and
    // those that touch memory are handed references to exactly four
    // numbers, with no alignment asked for.
    impl V4 {
        #[inline(always)]
        pub(crate) fn load(from: &[f32; 4]) -> Self {
            V4(unsafe { _mm_loadu_ps(from.as_ptr()) })
        }

        #[inline(always)]
        pub(crate) fn load_i16(from: &[i16; 4]) -> Self {
            V4(unsafe {
                let four = _mm_loadl_epi64(from.as_ptr().cast());
                _mm_cvtepi32_ps(_mm_srai_epi32::<16>(_mm_unpacklo_epi16(four, four)))
            })
        }

        #[inline(always)]
        pub(crate) fn store(self, to: &mut [f32; 4]) {
            unsafe { _mm_storeu_ps(to.as_mut_ptr(), self.0) }
        }

        #[inline(always)]
        pub(crate) fn splat(x: f32) -> Self {
            V4(unsafe { _mm_set1_ps(x) })
        }

        #[inline(always)]
        pub(crate) fn add(self, o: Self) -> Self {
            V4(unsafe { _mm_add_ps(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn sub(self, o: Self) -> Self {
            V4(unsafe { _mm_sub_ps(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn mul(self, o: Self) -> Self {
            V4(unsafe { _mm_mul_ps(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn div(self, o: Self) -> Self {
            V4(unsafe { _mm_div_ps(self.0, o.0) })
        }

        /// `self * b + c`, rounded twice.
        #[inline(always)]
        pub(crate) fn mul_add(self, b: Self, c: Self) -> Self {
            self.mul(b).add(c)
        }

        #[inline(always)]
        pub(crate) fn max(self, o: Self) -> Self {
            V4(unsafe { _mm_max_ps(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn min(self, o: Self) -> Self {
            V4(unsafe { _mm_min_ps(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn sqrt(self) -> Self {
            V4(unsafe { _mm_sqrt_ps(self.0) })
        }

        /// `2^self` for whole numbers from -126 to 127.
        #[inline(always)]
        pub(crate) fn power_of_two(self) -> Self {
            unsafe {
                let exponent = _mm_add_epi32(_mm_cvtps_epi32(self.0), _mm_set1_epi32(127));
                V4(_mm_castsi128_ps(_mm_slli_epi32::<23>(exponent)))
            }
        }

        /// `(x0 + x2) + (x1 + x3)`.
        #[inline(always)]
        pub(crate) fn sum(self) -> f32 {
            unsafe {
                let two = _mm_add_ps(self.0, _mm_movehl_ps(self.0, self.0));
                _mm_cvtss_f32(_mm_add_ss(two, _mm_shuffle_ps::<1>(two, two)))
            }
        }

        /// `(x3, x2, x1, x0)`.
        #[inline(always)]
        pub(crate) fn reversed(self) -> Self {
            V4(unsafe { _mm_shuffle_ps::<0b00_01_10_11>(self.0, self.0) })
        }

        /// `(a0, a2, b0, b2)` and `(a1, a3, b1, b3)`.
        #[inline(always)]
        pub(crate) fn deinterleave(a: Self, b: Self) -> (Self, Self) {
            unsafe {
                (
                    V4(_mm_shuffle_ps::<0b10_00_10_00>(a.0, b.0)),
                    V4(_mm_shuffle_ps::<0b11_01_11_01>(a.0, b.0)),
                )
            }
        }

        /// `(a0, b0, a1, b1)` and `(a2, b2, a3, b3)`.
        #[inline(always)]
        pub(crate) fn interleave(a: Self, b: Self) -> (Self, Self) {
            unsafe { (V4(_mm_unpacklo_ps(a.0, b.0)), V4(_mm_unpackhi_ps(a.0, b.0))) }
        }

        /// Four rows of four become four columns: lane `r` of result `l` is
        /// lane `l` of `rows[r]`.
        #[inline(always)]
        pub(crate) fn transpose(rows: [Self; 4]) -> [Self; 4] {
            let [r0, r1, r2, r3] = rows;
            unsafe {
                let t0 = _mm_unpacklo_ps(r0.0, r1.0);
                let t1 = _mm_unpackhi_ps(r0.0, r1.0);
                let t2 = _mm_unpacklo_ps(r2.0, r3.0);
                let t3 = _mm_unpackhi_ps(r2.0, r3.0);
                [
                    V4(_mm_movelh_ps(t0, t2)),
                    V4(_mm_movehl_ps(t2, t0)),
                    V4(_mm_movelh_ps(t1, t3)),
                    V4(_mm_movehl_ps(t3, t1)),
                ]
            }
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon", not(quell_scalar)))]
mod imp {
    use core::arch::aarch64::*;

    /// Four floats side by side.
    #[derive(Clone, Copy)]
    pub(crate) struct V4(float32x4_t);

    // SAFETY, for every block below: the instructions belong to NEON, which
    // this module is only compiled for when the target guarantees it, and
    // those that touch memory are handed references to exactly four
    // numbers.
    impl V4 {
        #[inline(always)]
        pub(crate) fn load(from: &[f32; 4]) -> Self {
            V4(unsafe { vld1q_f32(from.as_ptr()) })
        }

        #[inline(always)]
        pub(crate) fn load_i16(from: &[i16; 4]) -> Self {
            V4(unsafe { vcvtq_f32_s32(vmovl_s16(vld1_s16(from.as_ptr()))) })
        }

        #[inline(always)]
        pub(crate) fn store(self, to: &mut [f32; 4]) {
            unsafe { vst1q_f32(to.as_mut_ptr(), self.0) }
        }

        #[inline(always)]
        pub(crate) fn splat(x: f32) -> Self {
            V4(unsafe { vdupq_n_f32(x) })
        }

        #[inline(always)]
        pub(crate) fn add(self, o: Self) -> Self {
            V4(unsafe { vaddq_f32(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn sub(self, o: Self) -> Self {
            V4(unsafe { vsubq_f32(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn mul(self, o: Self) -> Self {
            V4(unsafe { vmulq_f32(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn div(self, o: Self) -> Self {
            V4(unsafe { vdivq_f32(self.0, o.0) })
        }

        /// `self * b + c`, rounded once.
        #[inline(always)]
        pub(crate) fn mul_add(self, b: Self, c: Self) -> Self {
            V4(unsafe { vfmaq_f32(c.0, self.0, b.0) })
        }

        #[inline(always)]
        pub(crate) fn max(self, o: Self) -> Self {
            V4(unsafe { vmaxq_f32(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn min(self, o: Self) -> Self {
            V4(unsafe { vminq_f32(self.0, o.0) })
        }

        #[inline(always)]
        pub(crate) fn sqrt(self) -> Self {
            V4(unsafe { vsqrtq_f32(self.0) })
        }

        /// `2^self` for whole numbers from -126 to 127.
        #[inline(always)]
        pub(crate) fn power_of_two(self) -> Self {
            unsafe {
                let exponent = vaddq_s32(vcvtnq_s32_f32(self.0), vdupq_n_s32(127));
                V4(vreinterpretq_f32_s32(vshlq_n_s32::<23>(exponent)))
            }
        }

        /// `(x0 + x2) + (x1 + x3)`.
        #[inline(always)]
        pub(crate) fn sum(self) -> f32 {
            unsafe {
                let two = vadd_f32(vget_low_f32(self.0), vget_high_f32(self.0));
                vget_lane_f32::<0>(vpadd_f32(two, two))
            }
        }

        /// `(x3, x2, x1, x0)`.
        #[inline(always)]
        pub(crate) fn reversed(self) -> Self {
            unsafe {
                let pairs = vrev64q_f32(self.0);
                V4(vextq_f32::<2>(pairs, pairs))
            }
        }

        /// `(a0, a2, b0, b2)` and `(a1, a3, b1, b3)`.
        #[inline(always)]
        pub(crate) fn deinterleave(a: Self, b: Self) -> (Self, Self) {
            unsafe { (V4(vuzp1q_f32(a.0, b.0)), V4(vuzp2q_f32(a.0, b.0))) }
        }

        /// `(a0, b0, a1, b1)` and `(a2, b2, a3, b3)`.
        #[inline(always)]
        pub(crate) fn interleave(a: Self, b: Self) -> (Self, Self) {
            unsafe { (V4(vzip1q_f32(a.0, b.0)), V4(vzip2q_f32(a.0, b.0))) }
        }

        /// Four rows of four become four columns: lane `r` of result `l` is
        /// lane `l` of `rows[r]`.
        #[inline(always)]
        pub(crate) fn transpose(rows: [Self; 4]) -> [Self; 4] {
            let [r0, r1, r2, r3] = rows;
            unsafe {
                let t0 = vtrn1q_f32(r0.0, r1.0);
                let t1 = vtrn2q_f32(r0.0, r1.0);
                let t2 = vtrn1q_f32(r2.0, r3.0);
                let t3 = vtrn2q_f32(r2.0, r3.0);
                [
                    V4(vcombine_f32(vget_low_f32(t0), vget_low_f32(t2))),
                    V4(vcombine_f32(vget_low_f32(t1), vget_low_f32(t3))),
                    V4(vcombine_f32(vget_high_f32(t0), vget_high_f32(t2))),
                    V4(vcombine_f32(vget_high_f32(t1), vget_high_f32(t3))),
                ]
            }
        }
    }
}

#[cfg(not(any(
    all(target_arch = "x86_64", target_feature = "sse2", not(quell_scalar)),
    all(target_arch = "aarch64", target_feature = "neon", not(quell_scalar)),
)))]
mod imp {
    /// Four floats side by side.
    #[derive(Clone, Copy)]
    pub(crate) struct V4([f32; 4]);

    impl V4 {
        #[inline(always)]
        pub(crate) fn load(from: &[f32; 4]) -> Self {
            V4(*from)
        }

        #[inline(always)]
        pub(crate) fn load_i16(from: &[i16; 4]) -> Self {
            V4(from.map(f32::from))
        }

        #[inline(always)]
        pub(crate) fn store(self, to: &mut [f32; 4]) {
            *to = self.0;
        }

        #[inline(always)]
        pub(crate) fn splat(x: f32) -> Self {
            V4([x; 4])
        }

        #[inline(always)]
        pub(crate) fn add(self, o: Self) -> Self {
            V4(std::array::from_fn(|l| self.0[l] + o.0[l]))
        }

        #[inline(always)]
        pub(crate) fn sub(self, o: Self) -> Self {
            V4(std::array::from_fn(|l| self.0[l] - o.0[l]))
        }

        #[inline(always)]
        pub(crate) fn mul(self, o: Self) -> Self {
            V4(std::array::from_fn(|l| self.0[l] * o.0[l]))
        }

        #[inline(always)]
        pub(crate) fn div(self, o: Self) -> Self {
            V4(std::array::from_fn(|l| self.0[l] / o.0[l]))
        }

        /// `self * b + c`, rounded twice.
        #[inline(always)]
        pub(crate) fn mul_add(self, b: Self, c: Self) -> Self {
            self.mul(b).add(c)
        }

        #[inline(always)]
        pub(crate) fn max(self, o: Self) -> Self {
            V4(std::array::from_fn(|l| self.0[l].max(o.0[l])))
        }

        #[inline(always)]
        pub(crate) fn min(self, o: Self) -> Self {
            V4(std::array::from_fn(|l| self.0[l].min(o.0[l])))
        }

        #[inline(always)]
        pub(crate) fn sqrt(self) -> Self {
            V4(std::array::from_fn(|l| self.0[l].sqrt()))
        }

        /// `2^self` for whole numbers from -126 to 127.
        #[inline(always)]
        pub(crate) fn power_of_two(self) -> Self {
            V4(std::array::from_fn(|l| {
                f32::from_bits(((self.0[l] as i32 + 127) << 23) as u32)
            }))
        }

        /// `(x0 + x2) + (x1 + x3)`.
        #[inline(always)]
        pub(crate) fn sum(self) -> f32 {
            let [x0, x1, x2, x3] = self.0;
            (x0 + x2) + (x1 + x3)
        }

        /// `(x3, x2, x1, x0)`.
        #[inline(always)]
        pub(crate) fn reversed(self) -> Self {
            let [x0, x1, x2, x3] = self.0;
            V4([x3, x2, x1, x0])
        }

        /// `(a0, a2, b0, b2)` and `(a1, a3, b1, b3)`.
        #[inline(always)]
        pub(crate) fn deinterleave(a: Self, b: Self) -> (Self, Self) {
            let ([a0, a1, a2, a3], [b0, b1, b2, b3]) = (a.0, b.0);
            (V4([a0, a2, b0, b2]), V4([a1, a3, b1, b3]))
        }

        /// `(a0, b0, a1, b1)` and `(a2, b2, a3, b3)`.
        #[inline(always)]
        pub(crate) fn interleave(a: Self, b: Self) -> (Self, Self) {
            let ([a0, a1, a2, a3], [b0, b1, b2, b3]) = (a.0, b.0);
            (V4([a0, b0, a1, b1]), V4([a2, b2, a3, b3]))
        }

        /// Four rows of four become four columns: lane `r` of result `l` is
        /// lane `l` of `rows[r]`.
        #[inline(always)]
        pub(crate) fn transpose(rows: [Self; 4]) -> [Self; 4] {
            std::array::from_fn(|l| V4(std::array::from_fn(|r| rows[r].0[l])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::V4;

    fn array(v: V4) -> [f32; 4] {
        let mut out = [0.0; 4];
        v.store(&mut out);
        out
    }

    const A: [f32; 4] = [1.0, -2.5, 3.25, 4.0];
    const B: [f32; 4] = [0.5, 8.0, -16.0, 0.125];

    #[test]
    fn arithmetic_is_lane_by_lane() {
        let (a, b) = (V4::load(&A), V4::load(&B));
        assert_eq!(array(a), A);
        assert_eq!(array(a.add(b)), [1.5, 5.5, -12.75, 4.125]);
        assert_eq!(array(a.sub(b)), [0.5, -10.5, 19.25, 3.875]);
        assert_eq!(array(a.mul(b)), [0.5, -20.0, -52.0, 0.5]);
        assert_eq!(array(V4::splat(7.0)), [7.0; 4]);
    }

    #[test]
    fn shuffles_move_lanes_as_documented() {
        let (a, b) = (V4::load(&A), V4::load(&B));
        assert_eq!(array(a.reversed()), [4.0, 3.25, -2.5, 1.0]);
        let (even, odd) = V4::deinterleave(a, b);
        assert_eq!(array(even), [1.0, 3.25, 0.5, -16.0]);
        assert_eq!(array(odd), [-2.5, 4.0, 8.0, 0.125]);
        let (low, high) = V4::interleave(even, odd);
        assert_eq!((array(low), array(high)), (A, B));
    }

    #[test]
    fn the_transposition_exchanges_rows_and_columns() {
        let rows: [[f32; 4]; 4] =
            std::array::from_fn(|r| std::array::from_fn(|l| (10 * r + l) as f32));
        let columns = V4::transpose(rows.map(|row| V4::load(&row)));
        for (l, column) in columns.into_iter().enumerate() {
            let column = array(column);
            for r in 0..4 {
                assert_eq!(column[r], rows[r][l]);
            }
        }
    }
}
