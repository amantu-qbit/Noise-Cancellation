//! Vector registers for the network and the echo canceller: 16, 8 or 4 floats
//! side by side.
//!
//! Both are a handful of loops that multiply. They are written once, against
//! the [`Lanes`] trait, and compiled once per instruction set. All methods are
//! inlined into a caller that has the instruction set switched on.

use crate::simd::V4;

/// A vector register of floats.
///
/// # Safety
/// Every method except the constructors of [`V4`] may use instructions of
/// the type's instruction set, so values of a type may only be created on a
/// processor that has it. `load`, `load_i16` and `store` touch `N` numbers,
/// which need not be aligned.
pub(crate) unsafe trait Lanes: Copy {
    /// Floats in a register.
    const N: usize;
    /// Registers of this kind that the processor has.
    const REGISTERS: usize;
    /// Whether [`mul_add`](Self::mul_add) is one instruction.
    const FUSED: bool;
    /// Registers side by side in one block of a matrix product.
    const WIDE: usize;

    unsafe fn load(from: *const f32) -> Self;
    unsafe fn load_i16(from: *const i16) -> Self;
    unsafe fn store(self, to: *mut f32);
    unsafe fn splat(x: f32) -> Self;
    unsafe fn add(self, o: Self) -> Self;
    unsafe fn sub(self, o: Self) -> Self;
    unsafe fn mul(self, o: Self) -> Self;
    unsafe fn div(self, o: Self) -> Self;
    /// `self * b + c`, rounded once where the processor can do that.
    unsafe fn mul_add(self, b: Self, c: Self) -> Self;
    unsafe fn max(self, o: Self) -> Self;
    unsafe fn min(self, o: Self) -> Self;
    unsafe fn sqrt(self) -> Self;
    /// `2^self` for whole numbers from -126 to 127.
    unsafe fn power_of_two(self) -> Self;
    /// The sum of all lanes.
    unsafe fn sum(self) -> f32;
}

/// `1 / (1 + e^-x)` for both arguments, within 3e-6. Taken together the two
/// need only one division.
#[inline(always)]
pub(crate) unsafe fn sigmoids<S: Lanes>(x: S, y: S) -> (S, S) {
    let one = S::splat(1.0);
    let (a, b) = (exp_minus(x).add(one), exp_minus(y).add(one));
    let both = one.div(a.mul(b));
    (both.mul(b), both.mul(a))
}

/// `e^-x`, with the argument limited to 30 either way.
#[inline(always)]
unsafe fn exp_minus<S: Lanes>(x: S) -> S {
    // 1.5 * 2^23: adding and subtracting it rounds to a whole number.
    const ROUND: f32 = 12_582_912.0;
    let limit = 30.0 * std::f32::consts::LOG2_E;
    let y = x.mul(S::splat(-std::f32::consts::LOG2_E));
    let y = y.max(S::splat(-limit)).min(S::splat(limit));
    let whole = y.add(S::splat(ROUND)).sub(S::splat(ROUND));
    let part = y.sub(whole);
    // 2^part for part in [-0.5, 0.5].
    let p = part
        .mul_add(S::splat(1.339_887_4e-3), S::splat(9.618_438e-3))
        .mul_add(part, S::splat(5.550_332_5e-2))
        .mul_add(part, S::splat(2.402_264_8e-1))
        .mul_add(part, S::splat(6.931_472e-1))
        .mul_add(part, S::splat(1.0));
    p.mul(whole.power_of_two())
}

/// Four lanes on every processor.
// SAFETY: the registers behind `V4` belong to the base instruction set.
unsafe impl Lanes for V4 {
    const N: usize = 4;
    const REGISTERS: usize = if cfg!(target_arch = "aarch64") {
        32
    } else {
        16
    };
    const FUSED: bool = cfg!(target_arch = "aarch64");
    const WIDE: usize = if cfg!(target_arch = "aarch64") { 4 } else { 2 };

    #[inline(always)]
    unsafe fn load(from: *const f32) -> Self {
        V4::load(&*from.cast::<[f32; 4]>())
    }
    #[inline(always)]
    unsafe fn load_i16(from: *const i16) -> Self {
        V4::load_i16(&*from.cast::<[i16; 4]>())
    }
    #[inline(always)]
    unsafe fn store(self, to: *mut f32) {
        V4::store(self, &mut *to.cast::<[f32; 4]>())
    }
    #[inline(always)]
    unsafe fn splat(x: f32) -> Self {
        V4::splat(x)
    }
    #[inline(always)]
    unsafe fn add(self, o: Self) -> Self {
        V4::add(self, o)
    }
    #[inline(always)]
    unsafe fn sub(self, o: Self) -> Self {
        V4::sub(self, o)
    }
    #[inline(always)]
    unsafe fn mul(self, o: Self) -> Self {
        V4::mul(self, o)
    }
    #[inline(always)]
    unsafe fn div(self, o: Self) -> Self {
        V4::div(self, o)
    }
    #[inline(always)]
    unsafe fn mul_add(self, b: Self, c: Self) -> Self {
        V4::mul_add(self, b, c)
    }
    #[inline(always)]
    unsafe fn max(self, o: Self) -> Self {
        V4::max(self, o)
    }
    #[inline(always)]
    unsafe fn min(self, o: Self) -> Self {
        V4::min(self, o)
    }
    #[inline(always)]
    unsafe fn sqrt(self) -> Self {
        V4::sqrt(self)
    }
    #[inline(always)]
    unsafe fn power_of_two(self) -> Self {
        V4::power_of_two(self)
    }
    #[inline(always)]
    unsafe fn sum(self) -> f32 {
        V4::sum(self)
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) use x86::{V16, V8};

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::Lanes;
    use core::arch::x86_64::*;

    /// Eight lanes: AVX2 with fused multiplication and addition.
    #[derive(Clone, Copy)]
    pub(crate) struct V8(__m256);

    // SAFETY: the instructions need AVX2 and FMA, which the caller of any of
    // these methods guarantees.
    unsafe impl Lanes for V8 {
        const N: usize = 8;
        const REGISTERS: usize = 16;
        const FUSED: bool = true;
        const WIDE: usize = 2;

        #[inline(always)]
        unsafe fn load(from: *const f32) -> Self {
            V8(_mm256_loadu_ps(from))
        }
        #[inline(always)]
        unsafe fn load_i16(from: *const i16) -> Self {
            let eight = _mm_loadu_si128(from.cast());
            V8(_mm256_cvtepi32_ps(_mm256_cvtepi16_epi32(eight)))
        }
        #[inline(always)]
        unsafe fn store(self, to: *mut f32) {
            _mm256_storeu_ps(to, self.0)
        }
        #[inline(always)]
        unsafe fn splat(x: f32) -> Self {
            V8(_mm256_set1_ps(x))
        }
        #[inline(always)]
        unsafe fn add(self, o: Self) -> Self {
            V8(_mm256_add_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn sub(self, o: Self) -> Self {
            V8(_mm256_sub_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn mul(self, o: Self) -> Self {
            V8(_mm256_mul_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn div(self, o: Self) -> Self {
            V8(_mm256_div_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn mul_add(self, b: Self, c: Self) -> Self {
            V8(_mm256_fmadd_ps(self.0, b.0, c.0))
        }
        #[inline(always)]
        unsafe fn max(self, o: Self) -> Self {
            V8(_mm256_max_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn min(self, o: Self) -> Self {
            V8(_mm256_min_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn sqrt(self) -> Self {
            V8(_mm256_sqrt_ps(self.0))
        }
        #[inline(always)]
        unsafe fn power_of_two(self) -> Self {
            let exponent = _mm256_add_epi32(_mm256_cvtps_epi32(self.0), _mm256_set1_epi32(127));
            V8(_mm256_castsi256_ps(_mm256_slli_epi32::<23>(exponent)))
        }
        #[inline(always)]
        unsafe fn sum(self) -> f32 {
            let four = _mm_add_ps(
                _mm256_castps256_ps128(self.0),
                _mm256_extractf128_ps::<1>(self.0),
            );
            let two = _mm_add_ps(four, _mm_movehl_ps(four, four));
            _mm_cvtss_f32(_mm_add_ss(two, _mm_shuffle_ps::<1>(two, two)))
        }
    }

    /// Sixteen lanes: AVX-512.
    #[derive(Clone, Copy)]
    pub(crate) struct V16(__m512);

    // SAFETY: the instructions need AVX-512F, which the caller of any of
    // these methods guarantees.
    unsafe impl Lanes for V16 {
        const N: usize = 16;
        const REGISTERS: usize = 32;
        const FUSED: bool = true;
        const WIDE: usize = 3;

        #[inline(always)]
        unsafe fn load(from: *const f32) -> Self {
            V16(_mm512_loadu_ps(from))
        }
        #[inline(always)]
        unsafe fn load_i16(from: *const i16) -> Self {
            let sixteen = _mm256_loadu_si256(from.cast());
            V16(_mm512_cvtepi32_ps(_mm512_cvtepi16_epi32(sixteen)))
        }
        #[inline(always)]
        unsafe fn store(self, to: *mut f32) {
            _mm512_storeu_ps(to, self.0)
        }
        #[inline(always)]
        unsafe fn splat(x: f32) -> Self {
            V16(_mm512_set1_ps(x))
        }
        #[inline(always)]
        unsafe fn add(self, o: Self) -> Self {
            V16(_mm512_add_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn sub(self, o: Self) -> Self {
            V16(_mm512_sub_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn mul(self, o: Self) -> Self {
            V16(_mm512_mul_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn div(self, o: Self) -> Self {
            V16(_mm512_div_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn mul_add(self, b: Self, c: Self) -> Self {
            V16(_mm512_fmadd_ps(self.0, b.0, c.0))
        }
        #[inline(always)]
        unsafe fn max(self, o: Self) -> Self {
            V16(_mm512_max_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn min(self, o: Self) -> Self {
            V16(_mm512_min_ps(self.0, o.0))
        }
        #[inline(always)]
        unsafe fn sqrt(self) -> Self {
            V16(_mm512_sqrt_ps(self.0))
        }
        #[inline(always)]
        unsafe fn power_of_two(self) -> Self {
            let exponent = _mm512_add_epi32(_mm512_cvtps_epi32(self.0), _mm512_set1_epi32(127));
            V16(_mm512_castsi512_ps(_mm512_slli_epi32::<23>(exponent)))
        }
        #[inline(always)]
        unsafe fn sum(self) -> f32 {
            _mm512_reduce_add_ps(self.0)
        }
    }
}
