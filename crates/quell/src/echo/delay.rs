//! How long ago was played what the microphone hears now?
//!
//! Between the program that hands a sound to the system and the microphone
//! that hears it lie buffers of unknown length, and between a server and
//! that microphone a network as well: more than a second at worst, and that
//! may jump at any time. The filter reaches back 160 ms, so it has to be told
//! where to begin.
//!
//! For every delay in question the search keeps the correlation of the two
//! signals at [`POINTS`] frequencies, smoothed over a third of a second, and
//! compares it with what chance alone would have made of signals as strong as
//! these. Only a delay that stands out clearly, several times in a row, is
//! reported.
//!
//! Whoever records what a loudspeaker plays may get hold of it after the
//! microphone has heard it. No filter can do anything about that, but the
//! search recognizes it, up to [`EARLY`] blocks, so that somebody else can.

use super::LAGS;
use crate::lanes::Lanes;

/// Frequencies that take part: every second one from 300 Hz to 3.4 kHz,
/// where telephones and small loudspeakers have something to say.
const POINTS: usize = 32;
const FIRST: usize = 6;
const STEP: usize = 2;
/// How much of the correlation is kept from block to block.
const KEEP: f32 = 0.97;
/// The usual power of a bin is smoothed over about 200 ms.
const RATE: f32 = 0.05;
/// Below about -75 and -82 dBFS the loudspeaker and the microphone say
/// nothing about the delay.
const QUIET_PLAYED: f32 = 4e-10;
const QUIET_HEARD: f32 = 4e-11;
/// Correlation is weighed as if chance had already made this much of it, so
/// that the first few blocks decide nothing.
const RESERVE: f32 = 3.0;
/// How many times chance a delay has to reach, how many times what the
/// filter covers now, and for how many blocks.
const CLEAR: f32 = 2.5;
const BETTER: f32 = 1.5;
const PATIENCE: u32 = 5;
/// Once a delay was the best for this many blocks, it takes more to leave it: somebody who speaks
/// here happens to resemble what was played a while ago more often than the delay really changes.
const SETTLED: u32 = 100;
const PATIENCE_THEN: u32 = 20;
/// The filter covers what matters while the strongest sound comes at most
/// this many blocks after its start.
const SLACK: usize = 4;
/// Blocks by which an echo may come before the signal that it stems from and
/// still be recognized. It is when the correlation comes this close to the
/// best of all, unless delays that are [`APART`] blocks longer look much the
/// same, as they do while a steady tone is played.
const EARLY: usize = 4;
const CLOSE: f32 = 0.8;
const APART: usize = 3;
/// Two voices that have nothing to do with each other are alike for a moment every now and then.
/// So an echo that seems to come too early has to do so twice: again after this many blocks, with
/// nothing in it that was there the first time, and before this many have passed.
const AGAIN: u32 = 20;
const LAPSE: u32 = 500;
/// All delays that are looked at, the shortest first.
const ROWS: usize = EARLY + LAGS;

/// The spectrum of a block at the points of the search.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug)]
struct Points {
    re: [f32; POINTS],
    im: [f32; POINTS],
}

impl Points {
    const ZERO: Self = Self {
        re: [0.0; POINTS],
        im: [0.0; POINTS],
    };
}

/// The same in half the memory, [`FINE`] times as large. Evened out, no
/// number is larger than 1.9.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug)]
struct Packed {
    re: [i16; POINTS],
    im: [i16; POINTS],
}

const FINE: f32 = 16384.0;

impl Packed {
    const ZERO: Self = Self {
        re: [0; POINTS],
        im: [0; POINTS],
    };

    fn new(points: &Points) -> Self {
        let whole = |x: &[f32; POINTS]| x.map(|x| (FINE * x) as i16);
        Self {
            re: whole(&points.re),
            im: whole(&points.im),
        }
    }
}

#[derive(Debug)]
pub(super) struct Search {
    /// The last blocks of the loudspeaker, evened out, and their power.
    played: Box<[Packed; LAGS]>,
    strength: [f32; LAGS],
    newest: usize,
    /// The blocks of the microphone before this one, in a ring.
    heard: [(Points, f32); EARLY],
    last_heard: usize,
    /// For every delay the correlation of the microphone with the
    /// loudspeaker, and how much of it would be there by chance.
    together: Box<[Points; ROWS]>,
    chance: [f32; ROWS],
    /// The usual power at each point.
    usual_played: [f32; POINTS],
    usual_heard: [f32; POINTS],
    /// The best delay of the last block, and how often in a row it was better
    /// than the present one.
    best: usize,
    times: u32,
    /// For how many blocks the present one was clearly the best.
    settled: u32,
    /// The same for the first row in which there is an echo, if it comes too
    /// early.
    first: usize,
    times_early: u32,
    /// The row in which it was clear the last time, and how many blocks ago.
    suspect: usize,
    since: u32,
}

impl Search {
    pub(super) fn new() -> Self {
        Self {
            played: Box::new([Packed::ZERO; LAGS]),
            strength: [0.0; LAGS],
            newest: 0,
            heard: [(Points::ZERO, 0.0); EARLY],
            last_heard: 0,
            together: Box::new([Points::ZERO; ROWS]),
            chance: [0.0; ROWS],
            usual_played: [0.0; POINTS],
            usual_heard: [0.0; POINTS],
            best: 0,
            times: 0,
            settled: 0,
            first: 0,
            times_early: 0,
            suspect: 0,
            since: u32::MAX,
        }
    }

    /// Forget what was played and heard, but not what was learned from it.
    /// With `keep`, what is played during the next block stays.
    pub(super) fn forget_audio(&mut self, keep: bool) {
        for slot in (0..LAGS).filter(|&slot| !(keep && slot == self.newest)) {
            self.played[slot] = Packed::ZERO;
            self.strength[slot] = 0.0;
        }
        self.heard.fill((Points::ZERO, 0.0));
    }

    /// Forget which delay seemed likely.
    fn start_over(&mut self) {
        self.together.fill(Points::ZERO);
        self.chance.fill(0.0);
        self.best = 0;
        self.times = 0;
        self.settled = 0;
        self.first = 0;
        self.times_early = 0;
        self.since = u32::MAX;
    }

    pub(super) fn reset(&mut self) {
        self.forget_audio(false);
        self.start_over();
        self.usual_played.fill(0.0);
        self.usual_heard.fill(0.0);
    }

    /// Takes the spectrum of what is played during the next block.
    #[inline(always)]
    pub(super) fn listen(&mut self, re: &[f32], im: &[f32]) {
        self.newest = (self.newest + LAGS - 1) % LAGS;
        let mut now = Points::ZERO;
        self.strength[self.newest] =
            even_out(re, im, &mut self.usual_played, QUIET_PLAYED, &mut now);
        self.played[self.newest] = Packed::new(&now);
    }

    /// Instead of [`step`](Self::step) for a block of the microphone that
    /// says nothing, because it is turned off.
    #[inline(always)]
    pub(super) fn skip(&mut self) {
        self.remember(Points::ZERO, 0.0);
    }

    #[inline(always)]
    fn remember(&mut self, heard: Points, strength: f32) {
        self.last_heard = (self.last_heard + EARLY - 1) % EARLY;
        self.heard[self.last_heard] = (heard, strength);
    }

    /// Takes the spectrum of a block of the microphone. Returns how many
    /// blocks ago what it hears was played, if that is clear and the filter,
    /// which begins `start` blocks ago, should move because of it. A number
    /// below zero says by how many blocks the loudspeaker signal comes too
    /// late; the search assumes that this is being changed, and starts over.
    ///
    /// # Safety
    /// The processor must have the instructions of `S`.
    #[inline(always)]
    pub(super) unsafe fn step<S: Lanes>(
        &mut self,
        re: &[f32],
        im: &[f32],
        start: usize,
    ) -> Option<isize> {
        let mut now = Points::ZERO;
        let strength = even_out(re, im, &mut self.usual_heard, QUIET_HEARD, &mut now);

        let mut score = [0.0f32; ROWS];
        for (row, (together, score)) in self.together.iter_mut().zip(&mut score).enumerate() {
            // What is played now with what was heard before, or the opposite.
            let (heard, strength, lag) = if row < EARLY {
                let (heard, strength) = &self.heard[(self.last_heard + EARLY - 1 - row) % EARLY];
                (heard, *strength, 0)
            } else {
                (&now, strength, row - EARLY)
            };
            let slot = (self.newest + lag) % LAGS;
            let sum = correlate::<S>(heard, &self.played[slot], together);
            let chance = &mut self.chance[row];
            *chance = KEEP * KEEP * *chance + self.strength[slot] * strength;
            *score = sum / POINTS as f32 / (*chance + RESERVE);
        }
        self.remember(now, strength);

        if let Some(blocks) = self.too_early(&score) {
            self.start_over();
            return Some(-(blocks as isize));
        }
        let score = &score[EARLY..];
        let mut best = 0;
        for lag in 1..LAGS {
            if score[lag] > score[best] {
                best = lag;
            }
        }
        let covered = start..(start + SLACK + 1).min(LAGS);
        let here = highest(&score[covered.clone()]);
        let elsewhere = !covered.contains(&best)
            && score[best] > CLEAR
            && score[best] > BETTER * here
            && best.abs_diff(self.best) <= 1;
        self.best = best;
        self.times = if elsewhere { self.times + 1 } else { 0 };
        if covered.contains(&best) && here > CLEAR {
            self.settled = self.settled.saturating_add(1);
        }
        let patience = match self.settled < SETTLED {
            true => PATIENCE,
            false => PATIENCE_THEN,
        };
        if self.times < patience {
            return None;
        }
        self.times = 0;
        self.settled = 0;
        Some(best as isize)
    }

    /// How many blocks the echo comes too early, if that has become clear.
    #[inline(always)]
    fn too_early(&mut self, score: &[f32; ROWS]) -> Option<usize> {
        self.since = self.since.saturating_add(1);
        if self.since <= AGAIN {
            if self.since == AGAIN {
                self.together[..EARLY].fill(Points::ZERO);
                self.chance[..EARLY].fill(0.0);
                self.times_early = 0;
            }
            return None;
        }
        let enough = CLEAR.max(CLOSE * highest(score));
        let first = score[..EARLY].iter().position(|&score| score > enough);
        let first = first.filter(|&row| score[row] > BETTER * highest(&score[row + APART..]));
        let same = first == Some(self.first);
        self.first = first.unwrap_or(EARLY);
        self.times_early = if same { self.times_early + 1 } else { 0 };
        if self.times_early < PATIENCE {
            return None;
        }
        let again = self.since < LAPSE && self.suspect.abs_diff(self.first) <= 1;
        (self.suspect, self.since) = (self.first, 0);
        again.then(|| EARLY - self.first)
    }
}

#[inline(always)]
fn highest(score: &[f32]) -> f32 {
    score.iter().fold(0.0, |a, &b| a.max(b))
}

/// Add what `heard` has in common with `past` to `together`, of which a
/// little is forgotten, and return the sum of its squares.
#[inline(always)]
unsafe fn correlate<S: Lanes>(heard: &Points, past: &Packed, together: &mut Points) -> f32 {
    let (keep, fine) = (S::splat(KEEP), S::splat(1.0 / FINE));
    let mut sum = S::splat(0.0);
    for i in (0..POINTS).step_by(S::N) {
        let x_re = S::load_i16(past.re.as_ptr().add(i)).mul(fine);
        let x_im = S::load_i16(past.im.as_ptr().add(i)).mul(fine);
        let d_re = S::load(heard.re.as_ptr().add(i));
        let d_im = S::load(heard.im.as_ptr().add(i));
        let (at_re, at_im) = (
            together.re.as_mut_ptr().add(i),
            together.im.as_mut_ptr().add(i),
        );
        let re = d_im.mul_add(x_im, d_re.mul_add(x_re, S::load(at_re).mul(keep)));
        let im = d_im
            .mul_add(x_re, S::load(at_im).mul(keep))
            .sub(d_re.mul(x_im));
        re.store(at_re);
        im.store(at_im);
        sum = im.mul_add(im, re.mul_add(re, sum));
    }
    sum.sum()
}

/// Divide the points of a spectrum by their usual loudness, so that all count
/// the same, and return their mean power after that. What is much louder than
/// usual counts for no more than three times as much.
#[inline(always)]
fn even_out(
    re: &[f32],
    im: &[f32],
    usual: &mut [f32; POINTS],
    quiet: f32,
    out: &mut Points,
) -> f32 {
    const BINS: usize = FIRST + STEP * (POINTS - 1) + 1;
    let (whole_re, whole_im) = (&re[..BINS], &im[..BINS]);
    let mut sum = 0.0;
    for i in 0..POINTS {
        let (re, im) = (whole_re[FIRST + STEP * i], whole_im[FIRST + STEP * i]);
        let power = re * re + im * im;
        usual[i] += RATE * (power - usual[i]);
        let scale = 1.0 / (usual[i].max(0.3 * power) + quiet);
        let root = scale.sqrt();
        out.re[i] = re * root;
        out.im[i] = im * root;
        sum += power * scale;
    }
    sum / POINTS as f32
}
