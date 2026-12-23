//! When a stream has recorded, or played, what.
//!
//! A stream that has come `n` seconds far at the time `t` would have begun at `t - n`, had it kept
//! its nominal pace all along. This *anchor* comes out the same for every block, whatever its
//! length, except for those that are late, and drifts with the clock of the device. When the
//! device loses sound or pauses, all blocks from then on seem to be late by as much.

use crate::number::Number;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicU32, AtomicU64};

/// How far the stream of a device has come. Its callback writes, anybody may read.
#[derive(Default)]
pub struct Progress {
    anchor: Number,
    /// When the last block came.
    last: Number,
    /// The usual length of a block, in seconds.
    period: Number,
    /// The latest anchor right before a block came, since somebody has asked.
    stalest: Number,
    frames: AtomicU64,
    blocks: AtomicU32,
}

impl Progress {
    /// Another `frames` frames have passed at `now`.
    pub fn advance(&self, now: f64, frames: usize, rate: u32) {
        let blocks = self.blocks.load(Relaxed);
        if frames > 0 {
            let seen = blocks.min(15) as f64 + 1.0;
            let period = self.period.get();
            self.period
                .set(period + (frames as f64 / rate as f64 - period) / seen);
        }
        let before = self.frames.load(Relaxed);
        let stale = now - before as f64 / rate as f64;
        self.stalest.set(self.stalest.get().max(stale));
        let frames = before + frames as u64;
        self.frames.store(frames, Relaxed);
        self.anchor.set(now - frames as f64 / rate as f64);
        self.last.set(now);
        self.blocks.store(blocks.wrapping_add(1), Release);
    }

    /// The usual length of a block, in seconds.
    pub fn period(&self) -> f64 {
        self.period.get()
    }

    /// Blocks that there have been.
    pub fn blocks(&self) -> u32 {
        self.blocks.load(Acquire)
    }

    /// The anchor that the stream had right before a block came, if this was the longest that
    /// anybody had to wait for one since this was asked the last time.
    pub fn stalest(&self) -> f64 {
        self.stalest.take()
    }
}

/// When a stream has recorded what, freed from the jitter of its blocks.
///
/// Blocks that are late once or for a moment change nothing. If all of them are, the stream has
/// lost sound or paused, and goes on with a new anchor; what was recorded before keeps its time.
/// Places in the recording are counted in seconds.
#[derive(Default)]
pub struct Timeline {
    anchor: f64,
    /// Change of the anchor per second.
    drift: f64,
    /// Blocks that the stream had when it was last looked at, when the last one came, and the
    /// length of the recording then.
    blocks: u32,
    last: f64,
    length: f64,
    /// Blocks that have agreed with the anchor, and seconds for which the clock has been watched.
    seen: f64,
    age: f64,
    strays: Option<Strays>,
    former: Option<Former>,
}

/// Blocks in a row that were too late.
struct Strays {
    /// When the first one came, and the length of the recording before it.
    since: f64,
    until: f64,
    earliest: f64,
    /// The anchor of the last one, and how many in a row were just as late.
    last: f64,
    alike: u32,
}

/// How it was before the stream has shifted.
struct Former {
    anchor: f64,
    seen: f64,
    /// The length of the recording then, and when the shift was noticed.
    until: f64,
    noticed: f64,
}

impl Timeline {
    /// A block that is later than this says nothing about the clock. None comes too early.
    const NEAR: f64 = 0.003;
    /// One that is a little late says little: it counts as if it were this late, at first, when
    /// the clock may be going wrong by any amount, and later.
    const UNSURE: f64 = 0.001;
    const SURE: f64 = 0.000_3;
    /// Blocks are not that late. If one seems to be, the stream has paused.
    const PAUSE: f64 = 0.1;
    /// The stream has shifted, too, if so many blocks are equally late, or all are for so long.
    const ALIKE: u32 = 4;
    const EQUAL: f64 = 0.001;
    const PERSISTENT: f64 = 0.25;
    /// Seconds after which it is certain that it has. Until then it may have been a mistake.
    const CERTAIN: f64 = 1.0;
    /// Less than this is hardly ever lost. It is the clock that is not known well enough.
    const SMALL: f64 = 0.005;
    /// How quickly the drift is found, per second: at first, when it may be anything, and later,
    /// the time in which one becomes the other, and the most per block. A few blocks prove little.
    const HURRY: f64 = 1.0;
    const HASTE: f64 = 0.1;
    const CALM: f64 = 5.0;
    const STEP: f64 = 0.05;
    /// The largest drift that is believed, and the longest time between two blocks that says
    /// anything about it.
    const FASTEST: f64 = 0.01;
    const LONGEST: f64 = 0.2;

    /// See how far the stream has come, and return whether something has arrived in time since the
    /// last look.
    pub fn follow(&mut self, progress: &Progress) -> bool {
        let blocks = progress.blocks();
        if blocks == self.blocks {
            return false;
        }
        self.blocks = blocks;
        let (now, anchor) = (progress.last.get(), progress.anchor.get());
        let elapsed = (now - self.last).max(0.0);
        self.last = now;
        let until = std::mem::replace(&mut self.length, now - anchor);
        if self.seen == 0.0 {
            self.begin(anchor);
            return true;
        }
        self.anchor += self.drift * elapsed;
        let error = anchor - self.anchor;
        let unknown = (-self.age / Self::CALM).exp();
        let span = elapsed.min(Self::LONGEST);
        let haste = Self::HASTE + (Self::HURRY - Self::HASTE) * unknown;
        let haste = haste.min(Self::STEP / span);
        if error > Self::NEAR {
            self.doubt(now, until, anchor);
            return false;
        }
        if error < -Self::NEAR {
            // All the others were late.
            self.begin(anchor);
            self.drift -= haste * haste * span * Self::NEAR;
            if let Some(former) = &self.former {
                let ago = now - former.noticed;
                let there = former.anchor + self.drift * ago;
                if ago < Self::CERTAIN && (anchor - there).abs() < Self::NEAR {
                    // So the stream has not shifted after all.
                    (self.anchor, self.seen) = (there, former.seen);
                    self.former = None;
                }
            }
            return true;
        }
        self.strays = None;
        self.seen += 1.0;
        self.age += elapsed;
        let error = error.min(Self::SURE + (Self::UNSURE - Self::SURE) * unknown);
        self.anchor += (2.0 * haste * span).max(self.seen.recip()).min(1.0) * error;
        self.drift += haste * haste * span * error;
        self.drift = self.drift.clamp(-Self::FASTEST, Self::FASTEST);
        true
    }

    /// A block with this anchor has come too late, at `now`. Before it, the recording had the
    /// length `until`.
    fn doubt(&mut self, now: f64, until: f64, anchor: f64) {
        let strays = self.strays.get_or_insert(Strays {
            since: now,
            until,
            earliest: anchor,
            last: anchor,
            alike: 0,
        });
        strays.earliest = strays.earliest.min(anchor);
        strays.alike = match (anchor - strays.last).abs() < Self::EQUAL {
            true => strays.alike + 1,
            false => 1,
        };
        strays.last = anchor;
        if anchor - self.anchor > Self::PAUSE
            || strays.alike >= Self::ALIKE
            || now - strays.since > Self::PERSISTENT
        {
            let (earliest, until) = (strays.earliest, strays.until);
            if earliest - self.anchor < Self::SMALL {
                self.age = 0.0;
            }
            self.former = Some(Former {
                anchor: self.anchor,
                seen: self.seen,
                until,
                noticed: now,
            });
            self.begin(earliest);
        }
    }

    /// Begin anew with what one block says. How fast the clock runs stays as it is known.
    fn begin(&mut self, anchor: f64) {
        self.anchor = anchor;
        self.seen = 1.0;
        self.strays = None;
    }

    pub fn anchor(&self) -> f64 {
        self.anchor
    }

    /// When the last block came.
    pub fn last(&self) -> f64 {
        self.last
    }

    /// When the sound was recorded that lies `place` seconds into the recording.
    pub fn time(&self, place: f64) -> f64 {
        match &self.former {
            Some(former) if place < former.until => former.anchor + place,
            _ => self.anchor + place,
        }
    }

    /// How many seconds into the recording the sound of `time` lies. If none was recorded then,
    /// this is minus infinity.
    pub fn place(&self, time: f64) -> f64 {
        let place = time - self.anchor;
        match &self.former {
            Some(former) if place < former.until => match time - former.anchor {
                place if place < former.until => place,
                _ => f64::NEG_INFINITY,
            },
            _ => place,
        }
    }
}
