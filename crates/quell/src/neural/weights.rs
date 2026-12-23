//! The trained numbers, unpacked once and shared by every stream.

use super::{above, decoded, BANDS, BLOCKS, DIM, GROUP, GROUPS, HIDDEN, READS, TAPS, ZONES};
use std::sync::OnceLock;

/// The files that `training/export.py` writes: a header, then every number as
/// a 16-bit float, in the order and layout in which they are used.
static PLAIN: &[u8] = include_bytes!("weights.bin");
/// Those of a network for streams with a loudspeaker next to the microphone.
/// It has learned to deal with what is left of an echo, and ends with the
/// weights for the hints about that.
static ECHO: &[u8] = include_bytes!("echo.bin");

const MAGIC: &[u8; 8] = b"QUELLNN1";
const SHAPE: [u32; 7] = [
    BANDS as u32,
    DIM as u32,
    BLOCKS as u32,
    HIDDEN as u32,
    GROUP as u32,
    ZONES as u32,
    TAPS as u32,
];
const HEADER: usize = 8 + 4 * SHAPE.len();

const ENCODE: usize = {
    let (mut sum, mut band) = (0, 0);
    while band < BANDS {
        sum += 3 * (READS[band].1 - READS[band].0) * DIM;
        band += 1;
    }
    sum
};
/// The hints about an echo are two planes instead of three.
const HEAR_LEN: usize = ENCODE / 3 * 2;
const DECODED: usize = {
    let (mut sum, mut band) = (0, 0);
    while band < BANDS {
        sum += decoded(band);
        band += 1;
    }
    sum
};

// Where each part of a block begins.
const DOWN: usize = 0;
const MIX_BIAS: usize = DOWN + GROUPS * HIDDEN * BANDS;
const UP: usize = MIX_BIAS + GROUPS * HIDDEN * GROUP;
const MEMORY: usize = UP + GROUPS * BANDS * HIDDEN;
const MEMORY_BIAS: usize = MEMORY + ZONES * DIM * 3 * DIM;
const FORGET: usize = MEMORY_BIAS + 3 * DIM;
const RESET: usize = FORGET + DIM;
const BLOCK: usize = RESET + DIM;

// Where each part of the whole begins.
const ENCODE_BIAS: usize = ENCODE;
const FIRST_BLOCK: usize = ENCODE_BIAS + BANDS * DIM;
const DECODE: usize = FIRST_BLOCK + BLOCKS * BLOCK;
const DECODE_BIAS: usize = DECODE + DIM * DECODED;
const VOICE: usize = DECODE_BIAS + DECODED;
const VOICE_BIAS: usize = VOICE + BANDS * DIM;
const ABOVE: usize = VOICE_BIAS + 16;
const ABOVE_BIAS: usize = ABOVE + above::INPUTS * 3 * DIM;
const ABOVE_FORGET: usize = ABOVE_BIAS + 3 * DIM;
const ABOVE_RESET: usize = ABOVE_FORGET + DIM;
const ABOVE_OUT: usize = ABOVE_RESET + DIM;
const ABOVE_OUT_BIAS: usize = ABOVE_OUT + DIM * 16;
const HEAR: usize = ABOVE_OUT_BIAS + 16;
const TOTAL: usize = HEAR + HEAR_LEN;

/// Sixteen floats on a cache line of their own.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Line([f32; 16]);

pub(crate) struct Weights(Box<[Line]>);

impl std::fmt::Debug for Weights {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Weights({} numbers)", self.0.len() * 16)
    }
}

impl Weights {
    /// The weights the crate comes with, for streams with or without an echo.
    pub(crate) fn built_in(echo: bool) -> &'static Weights {
        static WEIGHTS: [OnceLock<Weights>; 2] = [const { OnceLock::new() }; 2];
        WEIGHTS[echo as usize].get_or_init(|| {
            let (file, numbers) = if echo { (ECHO, TOTAL) } else { (PLAIN, HEAR) };
            Weights::parse(file, numbers).expect("the built-in weights are intact")
        })
    }

    /// Unpack a file with this many `numbers`. The others are zero, so hints
    /// change nothing if there are no weights for them.
    fn parse(file: &[u8], count: usize) -> Option<Weights> {
        let (header, numbers) = file.split_at_checked(HEADER)?;
        let shape = SHAPE.iter().flat_map(|n| n.to_le_bytes());
        if !header
            .iter()
            .copied()
            .eq(MAGIC.iter().copied().chain(shape))
            || numbers.len() != 2 * count
        {
            return None;
        }
        let mut lines = vec![Line([0.0; 16]); TOTAL / 16].into_boxed_slice();
        let halves = numbers.as_chunks().0.iter().copied();
        for (x, half) in lines.iter_mut().flat_map(|line| &mut line.0).zip(halves) {
            *x = half_to_float(u16::from_le_bytes(half));
        }
        Some(Weights(lines))
    }

    #[inline(always)]
    fn at(&self, offset: usize) -> *const f32 {
        debug_assert!(offset < TOTAL && offset.is_multiple_of(16));
        // SAFETY: `parse` made room for exactly `TOTAL` floats, and every
        // offset below is one of the constants above, all smaller.
        unsafe { self.0.as_ptr().cast::<f32>().add(offset) }
    }

    /// For every band `inputs x DIM` numbers, one band after the other.
    #[inline(always)]
    pub(super) fn encode(&self) -> *const f32 {
        self.at(0)
    }
    /// The same for the hints about an echo.
    #[inline(always)]
    pub(super) fn hear(&self) -> *const f32 {
        self.at(HEAR)
    }
    /// `BANDS x DIM`.
    #[inline(always)]
    pub(super) fn encode_bias(&self) -> *const f32 {
        self.at(ENCODE_BIAS)
    }
    #[inline(always)]
    fn block(&self, block: usize, offset: usize) -> *const f32 {
        self.at(FIRST_BLOCK + block * BLOCK + offset)
    }
    /// `HIDDEN x BANDS`.
    #[inline(always)]
    pub(super) fn down(&self, block: usize, group: usize) -> *const f32 {
        self.block(block, DOWN + group * HIDDEN * BANDS)
    }
    /// `HIDDEN x GROUP`.
    #[inline(always)]
    pub(super) fn mix_bias(&self, block: usize, group: usize) -> *const f32 {
        self.block(block, MIX_BIAS + group * HIDDEN * GROUP)
    }
    /// `BANDS x HIDDEN`.
    #[inline(always)]
    pub(super) fn up(&self, block: usize, group: usize) -> *const f32 {
        self.block(block, UP + group * BANDS * HIDDEN)
    }
    /// `DIM x 3 DIM`.
    #[inline(always)]
    pub(super) fn memory(&self, block: usize, zone: usize) -> *const f32 {
        self.block(block, MEMORY + zone * DIM * 3 * DIM)
    }
    /// `3 DIM`.
    #[inline(always)]
    pub(super) fn memory_bias(&self, block: usize) -> *const f32 {
        self.block(block, MEMORY_BIAS)
    }
    /// `DIM`.
    #[inline(always)]
    pub(super) fn forget(&self, block: usize) -> *const f32 {
        self.block(block, FORGET)
    }
    /// `DIM`.
    #[inline(always)]
    pub(super) fn reset(&self, block: usize) -> *const f32 {
        self.block(block, RESET)
    }
    /// For every band `DIM x decoded(band)` numbers.
    #[inline(always)]
    pub(super) fn decode(&self) -> *const f32 {
        self.at(DECODE)
    }
    /// For every band `decoded(band)` numbers.
    #[inline(always)]
    pub(super) fn decode_bias(&self) -> *const f32 {
        self.at(DECODE_BIAS)
    }
    /// `BANDS x DIM`.
    #[inline(always)]
    pub(super) fn voice(&self) -> *const f32 {
        self.at(VOICE)
    }
    #[inline(always)]
    pub(super) fn voice_bias(&self) -> f32 {
        self.0[VOICE_BIAS / 16].0[0]
    }

    // The small network for what lies above 8 kHz.

    /// `above::INPUTS x 3 DIM`.
    #[inline(always)]
    pub(super) fn above(&self) -> *const f32 {
        self.at(ABOVE)
    }
    /// `3 DIM`.
    #[inline(always)]
    pub(super) fn above_bias(&self) -> *const f32 {
        self.at(ABOVE_BIAS)
    }
    /// `DIM`.
    #[inline(always)]
    pub(super) fn above_forget(&self) -> *const f32 {
        self.at(ABOVE_FORGET)
    }
    /// `DIM`.
    #[inline(always)]
    pub(super) fn above_reset(&self) -> *const f32 {
        self.at(ABOVE_RESET)
    }
    /// `DIM x 16`, of which the first `above::BANDS` count.
    #[inline(always)]
    pub(super) fn above_out(&self) -> *const f32 {
        self.at(ABOVE_OUT)
    }
    /// `16`, of which the first `above::BANDS` count.
    #[inline(always)]
    pub(super) fn above_out_bias(&self) -> *const f32 {
        self.at(ABOVE_OUT_BIAS)
    }
}

/// Widen an IEEE 754 half-precision number.
fn half_to_float(half: u16) -> f32 {
    let sign = u32::from(half >> 15) << 31;
    let exponent = u32::from(half >> 10) & 0x1f;
    let fraction = u32::from(half) & 0x3ff;
    match (exponent, fraction) {
        (0, _) => f32::from_bits(sign | (fraction as f32 * 2f32.powi(-24)).to_bits()),
        (31, _) => f32::from_bits(sign | 0x7f80_0000 | fraction << 13),
        _ => f32::from_bits(sign | (exponent + 112) << 23 | fraction << 13),
    }
}
