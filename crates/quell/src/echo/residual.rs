//! How much of the echo is left, for a suppressor that has not learned what
//! an echo sounds like.
//!
//! In every zone the power that the canceller leaves is compared with that
//! of the prediction, and with that of the signal of the loudspeaker, which
//! says more while there is no good prediction yet. An echo keeps its ratio
//! to them. Somebody who talks on this side only ever adds to it, and has
//! pauses. So a value that three quarters of the ratios lie above belongs to
//! the echo, whether somebody talks or not.

use super::{Hints, EDGES, STRIDE, ZONES};
use crate::fastmath::{exp, ln};

/// By how much the ratio goes up in every frame in which it proves too low,
/// and goes down in every other one, in nepers of power: up to 50 dB in a
/// second.
const UP: f32 = 0.12;
const DOWN: f32 = 0.36;
/// The ratios start here, and may not get larger: 6 dB. Nor may they get
/// smaller than this, -87 dB.
const FIRST: f32 = 1.4;
const LAST: f32 = -20.0;
/// Frames count in which a hint is at least half as loud as usual, over
/// about 300 ms, and louder than -75 dBFS.
const USUAL_RATE: f32 = 0.03;
const QUIET: f32 = 3e-10;
/// The estimate dies away by so much per frame, as sound does in a room.
const LINGER: f32 = 0.7;
/// From the lower quartile to what is hardly ever exceeded.
const CAUTION: f32 = 4.0;
/// Noise varies, so a little more than its usual power is taken for noise.
const NOISE: f32 = 2.0;
/// Power that means nothing.
const TINY: f32 = 1e-14;
/// The filters end at 8 kHz. Above, the echo is taken to have the share in
/// the microphone that it has from this zone on, 4.6 kHz.
const TOP: usize = 13;

/// The ratio of what is left of the echo to a hint, in one zone.
#[derive(Clone, Copy, Debug)]
struct Link {
    usual: f32,
    ratio: f32,
}

impl Link {
    const NEW: Self = Self {
        usual: 0.0,
        ratio: FIRST,
    };

    /// Takes the power of the hint and of what is left. Returns the ratio.
    #[inline(always)]
    fn ratio(&mut self, hint: f32, left: f32) -> f32 {
        self.usual += USUAL_RATE * (hint - self.usual);
        if hint > QUIET && hint > 0.5 * self.usual {
            let now = ln((left + TINY) / hint);
            self.ratio += if now > self.ratio { UP } else { -DOWN };
            self.ratio = self.ratio.max(LAST).min(FIRST);
        }
        exp(self.ratio)
    }
}

#[derive(Debug)]
pub(crate) struct Residual {
    echo: [Link; ZONES],
    played: [Link; ZONES],
    /// What was found in the frame before.
    power: [f32; STRIDE],
    share_above: f32,
}

impl Residual {
    pub(crate) fn new() -> Self {
        Self {
            echo: [Link::NEW; ZONES],
            played: [Link::NEW; ZONES],
            power: [0.0; STRIDE],
            share_above: 0.0,
        }
    }

    /// Write the power of the echo in every bin of a frame of which the
    /// canceller has left `power`, `noise` of which is steady noise. That may
    /// be empty if it is not known.
    #[inline(always)]
    pub(crate) fn estimate(
        &mut self,
        power: &[f32],
        noise: &[f32],
        hints: &Hints,
        echo: &mut [f32],
    ) {
        let bins = power.len().min(EDGES[ZONES]);
        echo[0] = 0.0;
        for zone in 0..ZONES {
            let (from, to) = (EDGES[zone].min(bins), EDGES[zone + 1].min(bins));
            if from == to {
                break;
            }
            let mean = |x: &[f32]| x[from..to].iter().sum::<f32>() / (to - from) as f32;
            let mut left = mean(power);
            if !noise.is_empty() {
                left = (left - NOISE * mean(noise)).max(0.0);
            }
            let predicted = CAUTION * self.echo[zone].ratio(mean(&hints.echo), left);
            let played = CAUTION * self.played[zone].ratio(mean(&hints.played), left);
            for k in from..to {
                let now = (predicted * hints.echo[k]).max(played * hints.played[k]);
                echo[k] = now.max(LINGER * self.power[k]);
                self.power[k] = echo[k];
            }
        }
        if power.len() > bins {
            let sum = |x: &[f32]| x[EDGES[TOP]..bins].iter().sum::<f32>();
            let predicted = sum(&hints.echo);
            let share = (predicted + sum(echo)) / (predicted + sum(power) + TINY);
            self.share_above = share.min(1.0).max(LINGER * self.share_above);
            for k in bins..power.len() {
                echo[k] = self.share_above * power[k];
            }
        }
    }
}

/// Where a suppressor always lets a part of its input through: how much of
/// that part is not echo.
#[derive(Clone, Debug)]
pub(crate) struct Through {
    pub(crate) bins: [f32; STRIDE],
    /// For everything above 8 kHz.
    pub(crate) above: f32,
}

impl Through {
    pub(crate) const ALL: Self = Self {
        bins: [1.0; STRIDE],
        above: 1.0,
    };

    /// For a frame of the given power, and the power of the echo in it.
    #[inline(always)]
    pub(crate) fn beside(&mut self, power: &[f32], echo: &[f32]) {
        let bins = power.len().min(EDGES[ZONES]);
        for k in 0..bins {
            self.bins[k] = (1.0 - echo[k] / (power[k] + TINY)).max(0.0);
        }
        let last = power.len() - 1;
        self.above = (1.0 - echo[last] / (power[last] + TINY)).max(0.0);
    }
}
