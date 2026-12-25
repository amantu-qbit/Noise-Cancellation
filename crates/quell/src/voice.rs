//! Makes a voice sound better, whatever microphone it comes through.
//!
//! What the suppressor lets through is measured in [`BANDS`] bands of about
//! half an octave. While somebody speaks, four things are learned or done:
//!
//! 1. **Tone.** The long-term spectrum of this voice through this microphone
//!    is compared with that of many voices through good ones (Byrne et al.,
//!    1994). Voices differ, so only what lies outside of the usual range is
//!    corrected, in broad strokes and within limits. A band without speech in
//!    it, or with about as much noise, is not lifted.
//! 2. **Level.** Quiet and loud speakers are brought to [`TARGET`], and soft
//!    syllables a little closer to loud ones.
//! 3. **Sibilants** that stick out of the voice are lowered.
//! 4. **Peaks** above [`CEILING`] are lowered in the finished samples.
//!
//! The first three are one gain per band, applied to the spectrum before it
//! becomes sound again. So they cost next to nothing, need no time beyond
//! the overlap of the frames, and change without a click. A gain above one
//! dies away in a pause, also if others can be heard then, as long as they
//! stay well below the voice.

use crate::fastmath::{exp, ln};
use crate::spectral::{sum, sum_by};
use crate::stft::Plan;

/// Bands, by their centres in Hz.
const BANDS: usize = 16;
const CENTRES: [f32; BANDS] = [
    100.0, 150.0, 200.0, 300.0, 400.0, 550.0, 750.0, 1000.0, 1400.0, 2000.0, 2800.0, 4000.0,
    5600.0, 8000.0, 11000.0, 16000.0,
];
type Bands = [f32; BANDS];

/// The long-term spectrum of speech, as power per Hz in dB, against an
/// arbitrary level: the mean of men and women in twelve languages.
const NATURAL: Bands = [
    -0.1, 0.8, 2.7, 0.0, 1.6, -0.5, -5.5, -10.8, -13.4, -18.8, -21.5, -24.9, -27.6, -29.8, -32.4,
    -35.8,
];
/// By how many dB a good voice through a good microphone may lie below that,
/// or above. High voices have nothing in the lowest bands.
const BELOW: Bands = [
    40.0, 14.0, 8.0, 4.0, 4.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 4.0, 5.0, 6.0, 10.0, 14.0,
];
const ABOVE: Bands = [
    8.0, 6.0, 4.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 3.0, 4.0, 4.0, 5.0, 6.0, 8.0,
];
/// What lies outside of that is brought this far into it, in dB.
const INTO: f32 = 2.0;
/// The bands whose mean says how loud the voice is that is compared, 300 Hz
/// to 5 kHz: every microphone has them, more or less.
const MIDDLE: std::ops::Range<usize> = 3..12;
/// The most a band is lifted or lowered for the tone, in dB.
const MOST_TONE: f32 = 8.0;
/// A band is lifted less if it lies further than this below the range, in
/// dB, and not at all if it lies [`ABSENT`] below: then the line, not the
/// microphone, has left it out.
const PRESENT: f32 = 14.0;
const ABSENT: f32 = 24.0;
/// Whispering has no sound of the vocal cords, and must not be bent into a
/// voice that has. If 1.4 to 5.6 kHz lie this much above 200 to 550 Hz, in dB
/// against speech in general, the tone is corrected less, and not at all from
/// [`WHISPER`] on. Voices through a harsh microphone reach 16 dB.
const BRIGHT: f32 = 16.0;
const WHISPER: f32 = 20.0;
/// Nor is a band lifted whose speech is less than this above the noise of
/// the room, in dB. Every dB more allows for so much of a lift.
const NOISY: f32 = 8.0;
const PER_SNR: f32 = 0.7;

/// Speech is brought to this level: its power while somebody speaks, as dB
/// of full scale.
const TARGET: f32 = -20.0;
const MOST_LIFT: f32 = 18.0;
/// The most where every sudden sound passes for speech: less than what the
/// statistical model takes away from noise.
const MOST_LIFT_UNSURE: f32 = 10.0;
const MOST_CUT: f32 = 12.0;
/// The level is left alone within so many dB of the target. Once it is
/// corrected, that is done to the end.
const GOOD: f32 = 3.0;
/// After few frames of speech, the level is not known that well: then by so
/// many dB more, divided by their number.
const HASTE: f32 = 200.0;
/// By how many dB the level may change per frame, up and down.
const RISE: f32 = 0.2;
const FALL: f32 = 0.25;

/// Whoever speaks into the microphone comes within 4 dB of the level of the
/// voice in a third of the frames of speech, somebody in the background
/// hardly ever. So one counts from 0 to [`CREDIT`]: up by [`EARN`] with a
/// frame that is near, down by one with a frame of speech that is not, and by
/// less with one that is more than 20 dB below: a breath and the last of a
/// reverberation are that too. From [`BACK`] on, this is the voice; at 0 it is
/// no more. In a pause the count sinks to [`BACK`], as somebody else may be the
/// next to speak. What may be an echo counts for a pause, unless it is near.
/// Others are not lifted, and teach nothing.
const NEAR: f32 = 0.4;
/// For the voice itself, 10 dB below its level is still near. People lean back
/// or lower their voice, and the level, a mean over seconds, follows too late
/// to know them by. So they may be 8 dB softer from one word to the next and
/// keep their gain; somebody 14 dB below them does not get there often enough.
const STILL_NEAR: f32 = 0.1;
const FAINT: f32 = 0.01;
const CREDIT: f32 = 60.0;
const EARN: f32 = 3.0;
const BACK: f32 = 16.0;
/// Unless they go on for so many frames of speech, or for as long as the
/// voice has been heard before: then it is the voice that has become quieter,
/// or it began with a shout, and everything is learned anew.
const PATIENCE: f32 = 1000.0;
const SHORTEST: f32 = 150.0;
/// Speech that is less than 20 dB above the noise comes from further away:
/// then one waits four times as long.
const CLEAR: f32 = 100.0;
/// A shout counts for no more than this much above the level, 8 dB. If most of
/// the speech is louder than that for so many frames, it is no shout.
const LEAP: f32 = 6.3;
const LASTING: f32 = 80.0;

/// Syllables that are so many dB louder or softer than the target are brought
/// closer: what is above by a third, what is below by a quarter.
const LOUD: f32 = 8.0;
const SOFT: f32 = 8.0;
const MOST_SOFT: f32 = 3.0;
/// What is more than this above the target is taken away at once and
/// altogether. Usual speech hardly gets there, but a laugh or a shout after
/// quiet words does, with the gain that those need, and the limiter would
/// press it flat.
const TOO_LOUD: f32 = 10.0;

/// From this band on, 4.7 kHz, a sound that is louder than this, against the
/// level of the voice in dB, is a sharp s. Half of the rest is taken away.
const HISS: usize = 12;
const SHARP: f32 = -9.0;
const MOST_HISS: f32 = 8.0;

/// If only the voice at the microphone is wanted, everything else is turned
/// down while nothing comes within 7 dB of its level, by [`CLOSING`] per frame
/// down to [`CLOSED`]. Speech goes up and down, so one waits for so many
/// frames first.
const CLOSE_BY: f32 = 0.2;
const LINGER: f32 = 50.0;
const CLOSING: f32 = 0.75;
const CLOSED: f32 = 0.001;
/// A word may begin softly, and nobody can tell yet whose it is. So the first
/// frames of a sound after a pause of [`PAUSE`] frames are let through. What
/// is 45 dB below the voice is a pause.
const DOUBTFUL: f32 = 15.0;
/// If that was not the voice, the next sounds that begin get only so much of
/// this, until the voice is back.
const MISTRUST: f32 = 0.3;
const PAUSE: f32 = 30.0;
const SILENT: f32 = 3e-5;
/// Before so many frames of speech, the level is not known, and all is let
/// through.
const ACQUAINTED: f32 = 50.0;
/// Then the voice is not thought to have become quieter before others have
/// gone on for this many times as long.
const STUBBORN: f32 = 3.0;

/// Probability of speech from which a gain above one applies, and from which
/// on a frame teaches something about the voice.
const LIKELY: f32 = 0.5;
const CERTAIN: f32 = 0.9;
/// Frames that a gain above one is held after speech, and that it takes to
/// die away. Both are shorter after a short sound: a frame of speech counts
/// for so many frames of a pause, because noise passes for speech at times.
const HOLD: f32 = 30.0;
const FADE: f32 = 60.0;
const WORTH: f32 = 8.0;
/// How much of such a gain comes back per frame, so that it does not jump
/// where a word has begun already. For that, the first tenth of a second of a
/// word is half a dB softer.
const OPENING: f32 = 0.2;
/// Speech frames that the long-term spectrum is a mean of. The slow one is
/// what the tone goes by. If the other one is this many dB away from it, the
/// microphone has changed, and both start anew. With the same voice and
/// microphone, they stay within 2.5 dB of each other.
const SOON: f32 = 300.0;
const LONG: f32 = 3000.0;
const CHANGED: f32 = 3.0;
/// Every so many frames of speech it is found out anew what the tone needs.
const LESSON: u32 = 8;
/// Frames of speech after which the tone is corrected by half.
const DOUBT: f32 = 100.0;

/// No sample gets louder than this, 1 dB below full scale.
const CEILING: f32 = 0.891;
/// Pieces of a frame that the limiter looks at, and pieces of the next one:
/// as far as those are known already.
const PIECES: usize = 10;
const NEXT: usize = 3;
/// The limiter lets go by this factor per piece, 8 dB in 100 ms.
const RELEASE: f32 = 1.009;
/// Turning the whole on or off takes so many frames.
const FADE_IN: f32 = 10.0;

/// Power that means nothing.
const TINY: f32 = 1e-14;

fn db(power: f32) -> f32 {
    std::f32::consts::LOG10_E * 10.0 * ln(power + TINY)
}

fn power(db: f32) -> f32 {
    exp(std::f32::consts::LN_10 / 10.0 * db)
}

/// A mean over the last `most` values, or over all if there are fewer.
#[derive(Clone, Copy, Debug)]
struct Mean {
    bands: Bands,
    count: f32,
}

impl Mean {
    const NEW: Self = Self {
        bands: [0.0; BANDS],
        count: 0.0,
    };

    #[inline(always)]
    fn add(&mut self, values: &Bands, weight: f32, most: f32) {
        self.count = (self.count + 1.0).min(most);
        for (mean, &value) in self.bands.iter_mut().zip(values) {
            *mean += (weight * value - *mean) / self.count;
        }
    }
}

/// What a frame says about the voice: mean power per bin in each band, of
/// what the suppressor let through and, where nobody speaks, of what it got.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Heard {
    voice: Bands,
    input: Bands,
    speech: f32,
    /// Whether this is this side's voice for sure, rather than an echo.
    own: bool,
}

impl Heard {
    pub(crate) const NOTHING: Self = Self {
        voice: [0.0; BANDS],
        input: [0.0; BANDS],
        speech: 0.0,
        own: true,
    };

    pub(crate) fn louder(&self, other: &Self) -> bool {
        self.voice.iter().sum::<f32>() > other.voice.iter().sum::<f32>()
    }
}

/// What a denoiser has learned about a voice and the microphone it comes
/// through; see [`Denoiser::voice`](crate::Denoiser::voice).
#[derive(Clone, Debug)]
pub struct LearnedVoice {
    pub(crate) voice: Voice,
    pub(crate) sample_rate: u32,
}

impl LearnedVoice {
    /// The same for a stream that begins anew later on, such as the next call:
    /// the voice is probably, but not certainly, the same. If it turns out to
    /// be another one, that is found out within a few seconds.
    pub fn for_later(mut self) -> Self {
        self.voice.for_later();
        self
    }
}

/// How the voice sounds, and what is done about it.
#[derive(Clone, Debug)]
pub(crate) struct Voice {
    on: bool,
    /// Whether full scale is the most even if nothing else is done.
    ceiling: bool,
    most_lift: f32,
    /// How much of everything is applied, from 0 to 1.
    amount: f32,
    /// First bin of each band, one more for the end, and the centres.
    edges: [u16; BANDS + 1],
    centres: Bands,

    soon: Mean,
    long: Mean,
    noise: Mean,
    /// Power of speech after the correction of its tone, and the number of
    /// frames it is a mean of.
    level: f32,
    frames: f32,

    /// What is applied now, in dB, and where the tone is to go.
    tone: Bands,
    wanted: Bands,
    taught: u32,
    lift: f32,
    /// Where the level is to go, and whether it is on its way.
    goal: f32,
    moving: bool,
    syllable: f32,
    hiss: f32,
    /// How many frames the voice will be remembered for, up to
    /// `HOLD + FADE`, and how much of a gain above one applies.
    memory: f32,
    open: f32,
    /// See [`CREDIT`]. How many frames of speech others have gone on for.
    credit: f32,
    present: bool,
    others: f32,
    /// See [`LASTING`].
    shouts: f32,
    gains: Bands,

    /// Whether only the voice at the microphone is wanted, and how much of
    /// everything is let through for that.
    only_near: bool,
    door: f32,
    /// For how many frames it stays open yet, because of the voice or because
    /// a sound has just begun, and for how many there has been a pause.
    linger: f32,
    doubtful: f32,
    doubt: f32,
    pause: f32,

    /// The gain of the limiter, and the lowest that the last frame needed.
    limit: f32,
    needed: f32,
}

impl Voice {
    /// `sure` says whether speech is told from other sounds that come and go.
    pub(crate) fn new(plan: &Plan, on: bool, sure: bool) -> Self {
        let last = plan.bins();
        let bin = |hz: f32| ((hz / plan.bin_hz()).ceil() as usize).min(last) as u16;
        let mut edges = [last as u16; BANDS + 1];
        for band in 0..BANDS {
            let below = if band == 0 { 60.0 } else { CENTRES[band - 1] };
            edges[band] = bin((below * CENTRES[band]).sqrt());
        }
        Self {
            on,
            ceiling: false,
            most_lift: if sure { MOST_LIFT } else { MOST_LIFT_UNSURE },
            amount: if on { 1.0 } else { 0.0 },
            edges,
            centres: CENTRES.map(|hz| hz / plan.bin_hz()),
            soon: Mean::NEW,
            long: Mean::NEW,
            noise: Mean::NEW,
            level: 0.0,
            frames: 0.0,
            tone: [0.0; BANDS],
            wanted: [0.0; BANDS],
            taught: 0,
            lift: 0.0,
            goal: 0.0,
            moving: false,
            syllable: 0.0,
            hiss: 0.0,
            memory: 0.0,
            open: 0.0,
            credit: CREDIT,
            present: true,
            others: 0.0,
            shouts: 0.0,
            gains: [1.0; BANDS],
            only_near: false,
            door: 1.0,
            linger: 0.0,
            doubtful: 0.0,
            doubt: 1.0,
            pause: PAUSE,
            limit: 1.0,
            needed: 1.0,
        }
    }

    pub(crate) fn turn(&mut self, on: bool) {
        self.on = on;
    }

    pub(crate) fn only_near(&mut self, on: bool) {
        self.only_near = on;
    }

    pub(crate) fn hold_ceiling(&mut self, on: bool) {
        self.ceiling = on;
    }

    /// Whether there is anything to do to the voice, and to the peaks. After
    /// it has been turned off, that goes on until the last of it has died
    /// away.
    #[inline(always)]
    pub(crate) fn active(&self) -> bool {
        self.improves() || self.only_near || self.door < 1.0
    }

    #[inline(always)]
    fn improves(&self) -> bool {
        self.on || self.amount > 0.0
    }

    #[inline(always)]
    pub(crate) fn limits(&self) -> bool {
        self.improves() || self.ceiling || self.limit < 1.0
    }

    /// Forget the voice.
    pub(crate) fn reset(&mut self, plan: &Plan) {
        *self = Self {
            ceiling: self.ceiling,
            only_near: self.only_near,
            ..Self::new(plan, self.on, self.most_lift == MOST_LIFT)
        };
    }

    /// Go on with what another one has learned at the same rate. What is
    /// certain about speech with this model stays as it is.
    pub(crate) fn go_on_from(&mut self, known: &Self) {
        *self = Self {
            on: self.on,
            ceiling: self.ceiling,
            only_near: self.only_near,
            most_lift: self.most_lift,
            ..known.clone()
        };
    }

    /// Keep only what may hold for another call. A new voice is waited for no
    /// longer than one that has been heard for a moment.
    fn for_later(&mut self) {
        self.frames = self.frames.min(SHORTEST);
        (self.syllable, self.hiss) = (0.0, 0.0);
        (self.memory, self.open) = (0.0, 0.0);
        (self.credit, self.present) = (CREDIT, true);
        (self.others, self.shouts) = (0.0, 0.0);
        (self.limit, self.needed) = (1.0, 1.0);
        (self.door, self.linger) = (1.0, 0.0);
        (self.doubtful, self.doubt, self.pause) = (0.0, 1.0, PAUSE);
    }

    /// Go straight to what has been learned, where nothing has been heard yet
    /// that it would have to fit to.
    pub(crate) fn settle(&mut self) {
        self.wanted = self.correction();
        self.tone = self.wanted;
        self.lift = self.goal;
    }

    #[inline(always)]
    fn bins(&self, band: usize) -> std::ops::Range<usize> {
        self.edges[band] as usize..self.edges[band + 1] as usize
    }

    /// Measure a frame. `input` is the power of what the suppressor got, `re`
    /// and `im` are what it let through.
    #[inline(always)]
    pub(crate) fn measure(
        &self,
        input: &[f32],
        re: &[f32],
        im: &[f32],
        speech: f32,
        own: bool,
    ) -> Heard {
        let mut heard = Heard {
            speech,
            own,
            ..Heard::NOTHING
        };
        for band in 0..BANDS {
            let bins = self.bins(band);
            if bins.is_empty() {
                continue;
            }
            let share = 1.0 / bins.len() as f32;
            let (re, im) = (&re[bins.clone()], &im[bins.clone()]);
            heard.voice[band] = share * sum_by(re, im, |re, im| re * re + im * im);
            if speech < 1.0 - CERTAIN {
                heard.input[band] = share * sum(&input[bins]);
            }
        }
        heard
    }

    /// Power of the whole frame after `gains`, which are of power.
    #[inline(always)]
    fn total(&self, bands: &Bands, from: usize, gains: &Bands) -> f32 {
        let mut total = 0.0;
        for band in from..BANDS {
            total += self.bins(band).len() as f32 * bands[band] * gains[band];
        }
        total
    }

    /// Learn from a frame, and find the gains for it.
    #[inline(always)]
    pub(crate) fn follow(&mut self, heard: &Heard) {
        let toned = self.tone.map(power);
        let now = self.total(&heard.voice, 0, &toned);
        let speaks = heard.speech > LIKELY;
        let line = if self.present { STILL_NEAR } else { NEAR };
        let near = now > line * self.level;
        if speaks && (near || heard.own) {
            self.credit += if near {
                EARN
            } else if now > FAINT * self.level {
                -1.0
            } else {
                -0.25
            };
            self.credit = self.credit.max(0.0).min(CREDIT);
            self.present = self.credit > if self.present { 0.0 } else { BACK };
        } else if self.credit > BACK {
            self.credit -= 1.0;
        }
        let speaks = speaks && self.present;
        let memory = self.memory + if speaks { WORTH } else { -1.0 };
        self.memory = memory.max(0.0).min(HOLD + FADE);
        if heard.speech > LIKELY && heard.own {
            self.learn(heard, now);
        } else if heard.speech < 1.0 - CERTAIN && heard.own && now > 0.0 {
            self.noise.add(&heard.input, 1.0, SOON);
        }

        // Against the level that the voice is brought to.
        let above = db(now) + self.lift - TARGET;
        let mut syllable = 0.0;
        if above > LOUD {
            syllable = (LOUD - above.min(TOO_LOUD)) / 3.0 - (above - TOO_LOUD).max(0.0);
        } else if speaks {
            syllable = ((-SOFT - above) / 4.0).max(0.0).min(MOST_SOFT);
        }
        let pace = if syllable > self.syllable {
            0.1
        } else if above > TOO_LOUD {
            1.0
        } else {
            0.5
        };
        self.syllable += pace * (syllable - self.syllable);

        let sharp = db(self.total(&heard.voice, HISS, &toned)) + self.lift - TARGET - SHARP;
        let hiss = (-0.5 * sharp).min(0.0).max(-MOST_HISS);
        let pace = if hiss < self.hiss { 0.7 } else { 0.2 };
        self.hiss += pace * (hiss - self.hiss);

        let step = if self.on { 1.0 } else { -1.0 } / FADE_IN;
        self.amount = (self.amount + step).max(0.0).min(1.0);
        let open = if speaks && heard.speech > CERTAIN {
            1.0
        } else {
            (self.memory / FADE).min(1.0)
        };
        self.open = open.min(self.open + OPENING);
        for band in 0..BANDS {
            let mut gain = self.tone[band] + self.lift + self.syllable;
            if band >= HISS {
                gain += self.hiss;
            } else if band == HISS - 1 {
                gain += 0.5 * self.hiss;
            }
            if gain > 0.0 {
                gain *= self.open;
            }
            self.gains[band] = power(0.5 * self.amount * gain);
        }
        self.tend(now);
        if self.door < 1.0 {
            for gain in &mut self.gains {
                *gain *= self.door;
            }
        }
    }

    /// Open or close the door for a frame with the power `now`.
    #[inline(always)]
    fn tend(&mut self, now: f32) {
        let near = now > CLOSE_BY * self.level;
        let sounds = now > SILENT * self.level;
        if near {
            (self.linger, self.doubt) = (LINGER, 1.0);
        } else {
            self.linger = (self.linger - 1.0).max(0.0);
        }
        if sounds {
            if self.pause >= PAUSE {
                self.doubtful = DOUBTFUL;
            } else if self.doubtful > 0.0 {
                self.doubtful -= 1.0;
                if self.doubtful == 0.0 && self.linger == 0.0 {
                    self.doubt = MISTRUST;
                }
            }
            self.pause = 0.0;
        } else {
            self.pause = (self.pause + 1.0).min(PAUSE);
        }
        let open = if !self.only_near || self.frames < ACQUAINTED || self.linger > 0.0 {
            1.0
        } else if sounds && self.doubtful > 0.0 {
            self.doubt
        } else {
            CLOSED
        };
        self.door = open.max(CLOSING * self.door);
    }

    /// Learn from a frame of speech with the power `now`: by the voice, or by
    /// somebody else, which is of interest only if it does not end.
    #[inline(always)]
    fn learn(&mut self, heard: &Heard, now: f32) {
        if !self.present {
            let noise = self.total(&self.noise.bands, MIDDLE.start, &[1.0; BANDS]);
            self.others += if now > CLEAR * noise { 1.0 } else { 0.25 };
            let patience = if self.only_near { STUBBORN } else { 1.0 };
            if self.others < patience * self.frames.max(SHORTEST) {
                return;
            }
            (self.soon, self.long) = (Mean::NEW, Mean::NEW);
            (self.frames, self.level) = (0.0, now);
            (self.credit, self.present, self.others) = (CREDIT, true, 0.0);
        }
        self.others = (self.others - 1.0).max(0.0);
        if now < FAINT * self.level {
            return;
        }
        self.frames = (self.frames + 1.0).min(PATIENCE);
        let shout = now > LEAP * self.level;
        self.shouts += if shout { 1.0 } else { -0.1 };
        self.shouts = self.shouts.max(0.0).min(LASTING);
        let most = if self.frames < LASTING || self.shouts == LASTING {
            now
        } else {
            LEAP * self.level
        };
        self.level += (now.min(most) - self.level) / self.frames.min(SOON);

        if heard.speech > CERTAIN && now > 0.03 * self.level {
            // Against the level at the time, so that it does not matter how
            // loud the voice was when. A knock must not count for more than
            // speech does.
            let weight = (8.0 / now).min(1.0 / self.level);
            self.soon.add(&heard.voice, weight, SOON);
            self.long.add(&heard.voice, weight, LONG);
            // The means move slowly, so there is no need to look at them in
            // every frame.
            self.taught = (self.taught + 1) % LESSON;
            if self.taught == 0 {
                self.wanted = self.correction();
                if self.long.count > SOON && self.difference() > CHANGED {
                    (self.soon, self.long) = (Mean::NEW, Mean::NEW);
                }
            }
            for (tone, wanted) in self.tone.iter_mut().zip(&self.wanted) {
                *tone += 0.02 * (wanted - *tone);
            }
        }

        let ideal = (TARGET - db(self.level)).max(-MOST_CUT).min(self.most_lift);
        if (ideal - self.goal).abs() > GOOD + HASTE / self.frames {
            self.moving = true;
        }
        if self.moving {
            self.goal = ideal;
            self.moving = (self.goal - self.lift).abs() > 0.5;
        }
        self.lift += (self.goal - self.lift).max(-FALL).min(RISE);
    }

    /// How far the two long-term spectra are apart in dB, the level aside.
    fn difference(&self) -> f32 {
        let mut apart = [0.0; BANDS];
        for band in 0..BANDS {
            apart[band] = db(self.soon.bands[band]) - db(self.long.bands[band]);
        }
        let apart = &apart[2..14];
        let mean = apart.iter().sum::<f32>() / apart.len() as f32;
        let square = apart.iter().map(|d| (d - mean) * (d - mean)).sum::<f32>();
        (square / apart.len() as f32).sqrt()
    }

    /// The tone that the voice needs, as gains in dB.
    fn correction(&self) -> Bands {
        let voice = self.long.bands.map(db);
        let mut away: Bands = std::array::from_fn(|band| voice[band] - NATURAL[band]);
        let middle = away[MIDDLE].iter().sum::<f32>() / MIDDLE.len() as f32;
        let mut gains = [0.0; BANDS];
        let mut most = [0.0; BANDS];
        for band in 0..BANDS {
            away[band] -= middle;
            let (below, above) = (-away[band] - BELOW[band], away[band] - ABOVE[band]);
            let there = 1.0 - ((below - PRESENT) / (ABSENT - PRESENT)).max(0.0).min(1.0);
            let snr = voice[band] + db(self.level) - db(self.noise.bands[band]);
            most[band] = (PER_SNR * (snr - NOISY)).max(0.0).min(MOST_TONE) * there;
            let beyond = below.max(above);
            if beyond > 0.0 {
                // What is outside of the range goes well into it.
                let gain = beyond + beyond.min(INTO);
                // A band that is left out has no say in its neighbours.
                gains[band] = if below > above { gain * there } else { -gain };
            }
        }
        let bright = away[8..13].iter().sum::<f32>() / 5.0 - away[2..6].iter().sum::<f32>() / 4.0;
        let voiced = ((WHISPER - bright) / (WHISPER - BRIGHT)).max(0.0).min(1.0);
        let sure = voiced * self.long.count / (self.long.count + DOUBT);
        std::array::from_fn(|band| {
            let (before, after) = (band.max(1) - 1, (band + 1).min(BANDS - 1));
            let smooth = 0.25 * gains[before] + 0.5 * gains[band] + 0.25 * gains[after];
            sure * smooth.max(-MOST_TONE).min(most[band])
        })
    }

    /// Apply the gains to a spectrum. Between the centres of two bands they
    /// go over into each other.
    #[inline(always)]
    pub(crate) fn shape(&self, re: &mut [f32], im: &mut [f32]) {
        let mut apply = |from: usize, to: usize, gain: f32, slope: f32| {
            let to = to.min(re.len());
            if from < to {
                let (re, im) = (&mut re[from..to], &mut im[from..to]);
                for k in 0..re.len() {
                    let gain = gain + slope * k as f32;
                    re[k] *= gain;
                    im[k] *= gain;
                }
            }
        };
        let mut from = 0;
        let mut before = 0;
        for band in 0..BANDS {
            let to = self.centres[band].ceil() as usize;
            let width = self.centres[band] - self.centres[before];
            let slope = if band == 0 {
                0.0
            } else {
                (self.gains[band] - self.gains[before]) / width
            };
            let first = self.gains[before] + slope * (from as f32 - self.centres[before]);
            apply(from, to, first, slope);
            (from, before) = (to, band);
        }
        apply(from, usize::MAX, self.gains[before], 0.0);
    }
}

/// The largest sample in each piece of a frame, and in the first pieces of
/// the next one.
pub(crate) type Peaks = [f32; PIECES + NEXT];

/// The largest magnitude, with eight independent accumulators so that the
/// loop vectorises.
#[inline(always)]
fn highest(x: &[f32]) -> f32 {
    let (x, rest) = x.as_chunks::<8>();
    let mut most = [0.0f32; 8];
    for x in x {
        for j in 0..8 {
            let x = x[j].abs();
            most[j] = if x > most[j] { x } else { most[j] };
        }
    }
    let all = most.iter().chain(rest);
    all.fold(0.0, |m, x| m.max(x.abs()))
}

/// Raise `peaks` to those of a frame and of what is known of the next one:
/// what the window has not faded out of the overlap yet.
#[inline(always)]
pub(crate) fn look(frame: &[f32], next: &[f32], peaks: &mut Peaks) {
    let hop = frame.len();
    for (piece, peak) in peaks.iter_mut().enumerate() {
        let (from, to) = (piece * hop / PIECES, (piece + 1) * hop / PIECES);
        let samples = if piece < PIECES {
            &frame[from..to]
        } else {
            &next[from - hop..to - hop]
        };
        *peak = peak.max(highest(samples));
    }
}

/// How a limiter gets through a frame: its gain where each piece begins, and
/// the ceiling.
pub(crate) struct Course {
    gains: [f32; PIECES + 1],
    ceiling: f32,
}

impl Voice {
    /// Find a way through the peaks. None if they are all low enough.
    #[inline(always)]
    pub(crate) fn course(&mut self, peaks: &Peaks) -> Option<Course> {
        // On the way on or off, the ceiling comes down or goes up.
        let mut ceiling = CEILING / self.amount.max(0.01);
        if self.ceiling {
            ceiling = ceiling.min(1.0);
        }
        let highest = peaks.iter().fold(0.0f32, |m, &x| m.max(x));
        if self.limit >= 1.0 && highest <= ceiling {
            return None;
        }
        let mut gains = [1.0f32; PIECES + NEXT + 1];
        for (piece, &peak) in peaks.iter().enumerate() {
            let need = (ceiling / peak.max(ceiling)).min(1.0);
            gains[piece] = gains[piece].min(need);
            gains[piece + 1] = need;
        }
        // A low voice has a peak every 10 to 20 ms. To let go between two of
        // them would bend every wave, so it is held at what they need.
        let needed = gains[..=PIECES].iter().fold(1.0f32, |m, &x| m.min(x));
        let most = needed.min(self.needed);
        self.needed = needed;
        // Come down in time, by a third of the way in each piece.
        for piece in (0..PIECES + NEXT).rev() {
            gains[piece] = gains[piece].min(1.0 - (1.0 - gains[piece + 1]) * 0.67);
        }
        gains[0] = self.limit;
        for piece in 0..PIECES {
            let free = (gains[piece] * RELEASE).min(most).max(gains[piece]);
            gains[piece + 1] = gains[piece + 1].min(free);
        }
        self.limit = gains[PIECES];
        Some(Course {
            gains: *gains.first_chunk().expect("there are more"),
            ceiling,
        })
    }
}

impl Course {
    /// Lower a frame. A peak in the very first samples that nobody could know
    /// of is cut off.
    #[inline(always)]
    pub(crate) fn apply(&self, frame: &mut [f32]) {
        let hop = frame.len();
        for piece in 0..PIECES {
            let samples = &mut frame[piece * hop / PIECES..(piece + 1) * hop / PIECES];
            let from = self.gains[piece];
            let slope = (self.gains[piece + 1] - from) / samples.len() as f32;
            for (n, x) in samples.iter_mut().enumerate() {
                let limited = *x * (from + slope * n as f32);
                *x = limited.max(-self.ceiling).min(self.ceiling);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{wav, Config, Denoiser};

    const RATE: u32 = 48_000;

    /// Somebody who speaks in frames that are given one by one.
    struct Speaker {
        plan: std::sync::Arc<Plan>,
        voice: Voice,
        /// How loud, and how far from natural in each band, in dB.
        level: f32,
        tone: Bands,
        /// Power per bin of the noise of the room, in dB.
        noise: f32,
        own: bool,
        time: usize,
    }

    impl Speaker {
        fn new(rate: u32, sure: bool) -> Self {
            let plan = Plan::get(rate).unwrap();
            Self {
                voice: Voice::new(&plan, true, sure),
                plan,
                level: TARGET,
                tone: [0.0; BANDS],
                noise: -120.0,
                own: true,
                time: 0,
            }
        }

        /// A frame of speech that is so many dB louder or softer than others.
        fn heard(&self, louder: f32) -> Heard {
            let mut heard = Heard {
                speech: 1.0,
                own: self.own,
                ..Heard::NOTHING
            };
            for band in 0..BANDS {
                heard.voice[band] = power(NATURAL[band] + self.tone[band]);
            }
            let total = self.voice.total(&heard.voice, 0, &[1.0; BANDS]);
            let gain = power(self.level + louder) / total;
            heard.voice.iter_mut().for_each(|v| *v *= gain);
            heard
        }

        /// Loud and soft syllables; the mean of their power is `level`.
        fn speak(&mut self, frames: usize) {
            for _ in 0..frames {
                let louder = [4.0, 0.0, -10.0, 1.5, -25.0, -2.5][self.time / 4 % 6];
                self.time += 1;
                self.voice.follow(&self.heard(louder));
            }
        }

        fn pause(&mut self, frames: usize) {
            let quiet = Heard {
                voice: [1e-12; BANDS],
                input: [power(self.noise); BANDS],
                ..Heard::NOTHING
            };
            for _ in 0..frames {
                self.voice.follow(&quiet);
            }
        }

        /// The largest gain of all bands, in dB.
        fn gain(&self) -> f32 {
            2.0 * db(self.voice.gains.iter().fold(0.0, |m, g| g.max(m)))
        }
    }

    fn bright(tone: &mut Bands, from: usize, by: f32) {
        tone[from..].iter_mut().for_each(|t| *t += by);
    }

    #[test]
    fn a_natural_voice_is_left_alone_at_every_rate() {
        for rate in [8_000, 16_000, 24_000, 44_100, 48_000, 192_000] {
            // Once with everything the rate can carry, once from a line that
            // ends at 4 kHz.
            for end in [BANDS, 12] {
                let mut speaker = Speaker::new(rate, true);
                bright(&mut speaker.tone, end, -80.0);
                speaker.speak(2000);
                let tone = speaker.voice.tone;
                assert!(
                    tone.iter().all(|t| t.abs() < 0.3),
                    "{rate}, {end}: {tone:?}"
                );
                assert_eq!(speaker.voice.lift, 0.0);
            }
        }
    }

    #[test]
    fn a_dull_voice_is_lifted_only_where_it_stands_out_of_the_noise() {
        for (noise, least, most) in [(-120.0, 4.0, MOST_TONE), (-68.0, 0.0, 1.5)] {
            let mut speaker = Speaker::new(RATE, true);
            speaker.noise = noise;
            bright(&mut speaker.tone, 10, -12.0);
            speaker.pause(300);
            speaker.speak(1500);
            let lifted = speaker.voice.tone[11];
            println!("noise {noise}: {lifted:.1} dB");
            assert!((least..=most).contains(&lifted), "{noise}: {lifted}");
        }
    }

    #[test]
    fn another_microphone_is_noticed() {
        let mut speaker = Speaker::new(RATE, true);
        bright(&mut speaker.tone, 9, 14.0);
        speaker.speak(6000);
        assert!(speaker.voice.tone[11] < -5.0);
        speaker.tone = [0.0; BANDS];
        speaker.speak(1500);
        let tone = speaker.voice.tone;
        assert!(tone.iter().all(|t| t.abs() < 1.5), "{tone:?}");
    }

    #[test]
    fn whispering_is_not_bent_into_a_voice() {
        let mut speaker = Speaker::new(RATE, true);
        // What a speaker has been measured to do.
        speaker.tone = [
            -2.0, -4.0, -12.0, -10.0, -12.0, -12.0, -6.0, 0.0, 7.0, 9.0, 9.0, 14.0, 12.0, 7.0, 4.0,
            0.0,
        ];
        speaker.speak(3000);
        let tone = speaker.voice.tone;
        assert!(tone.iter().all(|t| t.abs() < 0.5), "{tone:?}");
    }

    #[test]
    fn the_level_moves_slowly_and_within_its_bounds() {
        for (sure, level, want) in [
            (true, -30.0, 10.0),
            (true, -60.0, MOST_LIFT),
            (false, -60.0, MOST_LIFT_UNSURE),
            (true, -2.0, -MOST_CUT),
            (true, TARGET + 2.0, 0.0),
        ] {
            let mut speaker = Speaker::new(RATE, sure);
            speaker.level = level;
            for _ in 0..1000 {
                let before = speaker.voice.lift;
                speaker.speak(1);
                assert!((speaker.voice.lift - before).abs() < 0.3);
            }
            let lift = speaker.voice.lift;
            assert!((lift - want).abs() < 1.5, "{level}: {lift}, not {want}");
        }
    }

    #[test]
    fn a_shout_is_forgotten_and_a_loud_start_too() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -35.0;
        speaker.speak(1500);
        let before = speaker.voice.lift;
        speaker.level = -10.0;
        speaker.speak(40);
        speaker.level = -35.0;
        for _ in 0..500 {
            speaker.speak(1);
            let lift = speaker.voice.lift;
            assert!((lift - before).abs() < 3.0, "{before} -> {lift}");
        }

        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -10.0;
        speaker.speak(300);
        speaker.level = -33.0;
        speaker.speak(700);
        let lift = speaker.voice.lift;
        assert!((lift - 13.0).abs() < 3.0, "{lift}");
    }

    #[test]
    fn a_microphone_that_gets_louder_is_soon_turned_down() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -35.0;
        speaker.speak(1500);
        speaker.level = -15.0;
        speaker.speak(500);
        let lift = speaker.voice.lift;
        assert!((lift + 5.0).abs() < 3.0, "{lift}");
    }

    /// Whoever leans back or lowers the voice is still the same, also if that
    /// happens in a pause.
    #[test]
    fn a_voice_that_gets_softer_keeps_its_gain() {
        for (softer, pause) in [(4.0, 0), (6.0, 0), (8.0, 0), (8.0, 100)] {
            let mut speaker = Speaker::new(RATE, true);
            speaker.level = -32.0;
            speaker.speak(1500);
            let lift = speaker.voice.lift;
            speaker.pause(pause);
            speaker.level -= softer;
            speaker.speak(5);
            for frame in 5..1000 {
                speaker.speak(1);
                let gain = speaker.gain();
                assert!(gain > lift - 1.0, "-{softer} dB, frame {frame}: {gain}");
            }
        }
    }

    #[test]
    fn a_gain_comes_and_goes_without_a_jump() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -38.0;
        speaker.speak(1500);
        let mut before = speaker.gain();
        let mut follow = |speaks: bool, level: f32, end: f32| {
            speaker.level = level;
            for _ in 0..300 {
                if speaks {
                    speaker.speak(1);
                } else {
                    speaker.pause(1);
                }
                let gain = speaker.gain();
                assert!((gain - before).abs() < 4.0, "{before} -> {gain}");
                before = gain;
            }
            assert!((before - end).abs() < 3.5, "{before}, not {end}");
        };
        follow(false, -38.0, 0.0);
        follow(true, -38.0, MOST_LIFT);
        // Somebody at the back of the room.
        follow(true, -58.0, 0.0);
        follow(true, -38.0, MOST_LIFT);
    }

    #[test]
    fn others_are_not_lifted_until_they_are_all_there_is() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -35.0;
        speaker.pause(100);
        speaker.speak(1500);
        let lift = speaker.voice.lift;
        assert!((speaker.gain() - lift).abs() < 1.0);
        // Somebody at the back of the room.
        speaker.level = -50.0;
        speaker.speak(200);
        speaker.speak(500);
        assert!(speaker.gain() < 0.1, "{} dB", speaker.gain());
        assert_eq!(speaker.voice.lift, lift);
        // The first loud words bring the gain back.
        speaker.level = -35.0;
        speaker.speak(24);
        assert!(speaker.gain() > lift - 1.0);
        // The same voice through a microphone that is turned down.
        speaker.level = -50.0;
        speaker.speak(1700);
        assert!(speaker.voice.lift > MOST_LIFT - 1.0);
        assert!(speaker.gain() > MOST_LIFT - 1.0);
    }

    #[test]
    fn others_who_begin_after_a_pause_are_found_out_sooner() {
        let taken = [0, 100].map(|pause| {
            let mut speaker = Speaker::new(RATE, true);
            speaker.level = -35.0;
            speaker.speak(1500);
            speaker.pause(pause);
            speaker.level = -50.0;
            let frames = (0..500).take_while(|_| {
                speaker.speak(1);
                speaker.voice.present
            });
            frames.count()
        });
        println!("others are taken for the voice for {taken:?} frames");
        assert!(taken[0] < 100 && taken[1] < 30, "{taken:?}");
    }

    #[test]
    fn others_in_a_noisy_room_take_longer() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -35.0;
        speaker.noise = -78.0;
        speaker.pause(300);
        speaker.speak(1500);
        speaker.level = -50.0;
        speaker.speak(2500);
        assert!(speaker.gain() < 0.1, "{} dB", speaker.gain());
    }

    #[test]
    fn an_echo_that_passes_for_speech_teaches_nothing() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.speak(500);
        let (level, tone) = (speaker.voice.level, speaker.voice.long.bands);
        (speaker.own, speaker.level) = (false, -30.0);
        bright(&mut speaker.tone, 9, 12.0);
        speaker.speak(3000);
        assert_eq!(speaker.voice.level, level);
        assert_eq!(speaker.voice.long.bands, tone);
    }

    #[test]
    fn whoever_answers_an_echo_has_the_gain_at_once() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -38.0;
        speaker.speak(1500);
        let lift = speaker.voice.lift;
        (speaker.own, speaker.level) = (false, -53.0);
        speaker.speak(500);
        speaker.pause(100);
        (speaker.own, speaker.level) = (true, -38.0);
        speaker.speak(5);
        assert!(speaker.gain() > lift - 1.0, "{} dB", speaker.gain());
    }

    #[test]
    fn soft_syllables_are_lifted_and_loud_ones_lowered() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.speak(500);
        for (louder, least, most) in [
            (0.0, -0.1, 0.1),
            (-16.0, 1.5, MOST_SOFT),
            (14.0, -5.0, -4.3),
        ] {
            for _ in 0..40 {
                speaker.voice.follow(&speaker.heard(louder));
            }
            let gain = speaker.gain();
            assert!((least..=most + 0.01).contains(&gain), "{louder}: {gain}");
        }
    }

    #[test]
    fn only_a_sharp_s_is_lowered() {
        for (sharp, least, most) in [(-12.0, -0.3, 0.1), (3.0, -7.0, -4.0)] {
            let mut speaker = Speaker::new(RATE, true);
            speaker.speak(500);
            let mut heard = speaker.heard(-60.0);
            let bins = speaker.voice.bins(HISS + 1).len() as f32;
            heard.voice[HISS + 1] = power(TARGET + sharp) / bins;
            for _ in 0..5 {
                speaker.voice.follow(&heard);
            }
            // Against the bands below, which an s has no part in.
            let gain = 2.0 * db(speaker.voice.gains[HISS + 1] / speaker.voice.gains[5]);
            println!("s at {sharp} dB: {gain:.1} dB");
            assert!((least..=most).contains(&gain), "{sharp}: {gain}");
        }
    }

    #[test]
    fn what_was_learned_before_the_first_word_applies_to_it() {
        let mut speaker = Speaker::new(RATE, true);
        speaker.level = -36.0;
        speaker.speak(60);
        assert!(speaker.voice.lift < 12.0);
        speaker.voice.settle();
        assert!(speaker.voice.lift > 13.0);
        speaker.voice.reset(&speaker.plan);
        assert_eq!(speaker.voice.lift, 0.0);
    }

    /// It comes with the gain that the quiet words needed.
    #[test]
    fn a_shout_after_quiet_words_hardly_touches_the_limiter() {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/typing_clean.wav");
        let (spec, sentence) = wav::read_file(file).unwrap();
        let config = Config::new(spec.sample_rate).voice_enhancement(true);
        for louder in [12.0, 18.0, 24.0] {
            let mut denoiser = Denoiser::new(config.clone()).unwrap();
            let mut out = vec![0.0; denoiser.frame_size()];
            let (mut lift, mut least) = (0.0, 0.0);
            for (times, level) in [(5, -16.0), (1, louder - 16.0)] {
                (lift, least) = (denoiser.voice.lift, 0.0f32);
                let gain = power(0.5 * level);
                let spoken: Vec<f32> = sentence.iter().map(|x| gain * x).collect();
                for frame in spoken.repeat(times).chunks_exact(out.len()) {
                    denoiser.process_frame(frame, &mut out);
                    least = least.min(2.0 * db(denoiser.voice.limit));
                }
            }
            println!("lift {lift:.1} dB, {louder} dB louder: limited by {least:.1} dB");
            assert!(lift > 14.0 && least > -2.0, "{louder}: {lift}, {least}");
        }
    }

    /// Without foresight it would come down at once, which is a crackle.
    #[test]
    fn the_limiter_comes_down_in_steps() {
        let mut speaker = Speaker::new(RATE, true);
        for at in 3..PIECES + NEXT {
            speaker.voice.limit = 1.0;
            let mut peaks = [0.5; PIECES + NEXT];
            peaks[at] = 4.0;
            let gains = speaker.voice.course(&peaks).unwrap().gains;
            let need = CEILING / 4.0;
            let steepest = gains.windows(2).map(|g| g[0] - g[1]).fold(0.0, f32::max);
            assert!(steepest < 0.45 * (1.0 - need), "{at}: {gains:?}");
            if at < PIECES {
                assert!(gains[at] <= need && gains[at + 1] <= need);
            }
        }
    }

    /// A low voice has a peak in every wave. If the gain rose between them, it
    /// would bend each wave, and be heard as a roughness.
    #[test]
    fn the_limiter_does_not_follow_the_waves_of_a_low_voice() {
        for period in [5, 8, 12, 16, 19] {
            let mut speaker = Speaker::new(RATE, true);
            for frame in 0..60 {
                let peaks = std::array::from_fn(|piece| {
                    if (frame * PIECES + piece).is_multiple_of(period) {
                        2.0
                    } else {
                        0.5
                    }
                });
                let gains = speaker.voice.course(&peaks).unwrap().gains;
                let (least, most) = gains
                    .iter()
                    .fold((1.0f32, 0.0f32), |(l, m), &g| (l.min(g), m.max(g)));
                if frame > 5 {
                    assert!(most < 1.001 * least, "{period} ms: {gains:?}");
                }
            }
            // It lets go once there is no more of it.
            let mut gone = 0;
            while let Some(course) = speaker.voice.course(&[0.5; PIECES + NEXT]) {
                let rises = course.gains.windows(2).all(|g| g[1] >= g[0]);
                assert!(rises && gone < 15, "{gone}: {:?}", course.gains);
                gone += 1;
            }
        }
    }
}
