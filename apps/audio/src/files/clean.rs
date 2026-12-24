//! Takes the noise out of a file, in the same memory however long it is.

use super::decode::{Decoder, Failure};
use super::peaks::Peaks;
use crate::clean::config;
use crate::resample::{Resampler, THOROUGH};
use crate::state::Model;
use crate::work::engine_rate;
use quell::wav::{WavSpec, WavWriter};
use quell::{Alignment, MultiChannelDenoiser};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::Path;

/// Seconds that the engine gets to know the noise from before it begins.
const PRIMING: f64 = 3.0;
/// The part of a file that is taken for noise: where it is least likely that somebody speaks.
const QUIET: f64 = 0.05;
/// Steps in which that is told apart.
const STEPS: usize = 20;

/// How to clean.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub model: Model,
    pub limit_db: f32,
    pub voice: bool,
}

/// What is known about a file that is being cleaned or has been.
pub struct Report {
    /// Length in seconds, once it is certain.
    pub duration: Option<f64>,
    pub progress: f32,
    pub before: Vec<f32>,
    pub after: Vec<f32>,
    pub removed_db: Option<f32>,
}

/// Why there is no clean file.
#[derive(Debug)]
pub enum Trouble {
    Reading(Failure),
    Writing(io::Error),
    /// The engine does not take so many channels.
    Channels,
    /// It was not wanted any more.
    Stopped,
}

/// Clean the file `from` into the new WAV file `to`. `tell` hears of the progress now and then, and
/// says whether to go on.
pub fn clean(
    from: &Path,
    to: &Path,
    settings: Settings,
    tell: &mut dyn FnMut(&Progress) -> bool,
) -> Result<Report, Trouble> {
    let mut source = Decoder::open(from).map_err(Trouble::Reading)?;
    let (rate, channels, length) = (source.rate(), source.channels(), source.length());
    let spec = WavSpec {
        bits_per_sample: if source.fine() { 24 } else { 16 },
        ..WavSpec::pcm16(rate, channels as u16)
    };
    let file = File::create(to).map_err(Trouble::Writing)?;
    let mut result = WavWriter::new(BufWriter::new(file), spec).map_err(Trouble::Writing)?;

    let mut read = |samples: &mut Vec<f32>| {
        let there = source
            .read(samples)
            .map_err(|error| Trouble::Reading(Failure::Closed(error)));
        there.map(|there| (there, source.progress()))
    };
    // The beginning is read first, for the engine to get to know the noise.
    let mut piece = Vec::new();
    let priming = (PRIMING * rate as f64) as usize * channels;
    let mut more = true;
    let mut part = 0.0;
    while more && piece.len() < priming {
        (more, part) = read(&mut piece)?;
    }
    let mut engine = Engine::new(rate, channels, settings, &piece).ok_or(Trouble::Channels)?;
    let mut progress = Progress {
        length,
        part,
        before: Peaks::default(),
        after: Peaks::default(),
    };
    let mut clean = Vec::new();
    loop {
        clean.clear();
        progress.before.push(&piece, channels);
        engine.process(&piece, &mut clean);
        if !more {
            engine.finish(&mut clean);
        }
        // What the engine and the converters give is as long as what they got, but for a frame.
        let missing = progress.before.length() - progress.after.length();
        clean.truncate(missing as usize * channels);
        if !more {
            clean.resize(missing as usize * channels, 0.0);
        }
        progress.after.push(&clean, channels);
        result.write_samples(&clean).map_err(Trouble::Writing)?;
        if !tell(&progress) {
            return Err(Trouble::Stopped);
        }
        if !more {
            break;
        }
        piece.clear();
        (more, progress.part) = read(&mut piece)?;
    }
    result.finalize().map_err(Trouble::Writing)?;
    progress.length = Some(progress.before.length());
    let removed_db = engine.removed(settings);
    let duration = Some(progress.before.length() as f64 / rate as f64);
    Ok(Report {
        duration,
        progress: 1.0,
        removed_db,
        ..progress.report()
    })
}

/// How far the cleaning has come.
pub struct Progress {
    /// Frames of the whole file, if it says so.
    length: Option<u64>,
    /// The part of the file that has been read.
    part: f64,
    before: Peaks,
    after: Peaks,
}

impl Progress {
    pub fn report(&self) -> Report {
        let done = self.after.length();
        let length = self
            .length
            .unwrap_or((done as f64 / self.part.max(1e-3)) as u64);
        Report {
            duration: None,
            progress: (done as f64 / length.max(1) as f64).min(1.0) as f32,
            before: self.before.draw(length),
            after: self.after.draw(length),
            removed_db: None,
        }
    }
}

/// The engine for one file, with what it takes to give it the rate that it needs.
struct Engine {
    denoiser: MultiChannelDenoiser,
    /// Converters to the rate of the engine and back, for every channel.
    converters: Option<[Vec<Resampler>; 2]>,
    /// Samples at the rate of the engine that wait until a frame is full.
    waiting: Vec<f32>,
    /// Samples of a frame.
    frame: usize,
    /// Power of the latest frames, which have not come out of the engine yet, and the probability
    /// of speech in them.
    inside: VecDeque<(f64, f32)>,
    /// Number of frames and the sums of their power before and after, by how likely there is
    /// speech in them.
    levels: [[f64; 3]; STEPS],
}

impl Engine {
    /// An engine that has heard the beginning of the file.
    fn new(rate: u32, channels: usize, settings: Settings, opening: &[f32]) -> Option<Self> {
        let inner = engine_rate(rate);
        let config = config(inner, settings.model, settings.limit_db, settings.voice);
        let denoiser = MultiChannelDenoiser::new(config, channels, Alignment::Aligned).ok()?;
        let converters = |from, to| {
            (0..channels)
                .map(|_| Resampler::new(from, to, THOROUGH))
                .collect::<Vec<_>>()
        };
        let mut engine = Self {
            frame: denoiser.frame_size() * channels,
            denoiser,
            converters: (inner != rate).then(|| [converters(rate, inner), converters(inner, rate)]),
            waiting: Vec::new(),
            inside: VecDeque::new(),
            levels: [[0.0; 3]; STEPS],
        };
        if let Some([into, _]) = &mut engine.converters {
            let mut converted = Vec::new();
            convert(into, opening, &mut converted, false);
            engine.denoiser.prime(&converted);
            *into = converters(rate, inner);
        } else {
            engine.denoiser.prime(opening);
        }
        Some(engine)
    }

    /// Clean interleaved samples and append what is ready to `out`.
    fn process(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        match &mut self.converters {
            Some([into, _]) => convert(into, samples, &mut self.waiting, false),
            None => self.waiting.extend_from_slice(samples),
        }
        self.work(out);
    }

    /// Append what is left to `out`.
    fn finish(&mut self, out: &mut Vec<f32>) {
        if let Some([into, _]) = &mut self.converters {
            convert(into, &[], &mut self.waiting, true);
            self.work(out);
        }
        let mut clean = Vec::new();
        self.denoiser.process(&self.waiting, &mut clean);
        self.denoiser.finish(&mut clean);
        match &mut self.converters {
            Some([_, back]) => convert(back, &clean, out, true),
            None => out.extend(clean),
        }
    }

    /// Clean all whole frames that are waiting.
    fn work(&mut self, out: &mut Vec<f32>) {
        let mut clean = Vec::new();
        let frames = self.waiting.chunks_exact(self.frame);
        for frame in frames {
            let begin = clean.len();
            self.denoiser.process(frame, &mut clean);
            self.inside
                .push_back((power(frame), self.denoiser.speech_probability()));
            // What comes out is a frame that went in earlier. A frame next to one with speech
            // may hold a bit of it.
            if clean.len() > begin {
                let speech = self
                    .inside
                    .iter()
                    .map(|(_, speech)| *speech)
                    .fold(0.0, f32::max);
                let before = self.inside.pop_front().map_or(0.0, |(power, _)| power);
                let step = ((speech * STEPS as f32) as usize).min(STEPS - 1);
                add(
                    &mut self.levels[step],
                    [1.0, before, power(&clean[begin..])],
                );
            }
        }
        self.waiting
            .drain(..self.waiting.len() / self.frame * self.frame);
        match &mut self.converters {
            Some([_, back]) => convert(back, &clean, out, false),
            None => out.extend(clean),
        }
    }

    /// By how many dB the noise was lowered, if there was any.
    fn removed(&self, settings: Settings) -> Option<f32> {
        let enough = QUIET * self.levels.iter().map(|[count, ..]| count).sum::<f64>();
        let mut noise = [0.0; 3];
        for level in &self.levels {
            if noise[0] < enough {
                add(&mut noise, *level);
            }
        }
        let [count, before, after] = noise;
        let mut removed = 10.0 * (before / after.max(1e-30)).log10();
        let [spoken, loud, new] = self.levels[STEPS - 1];
        if settings.voice && spoken > 0.0 && loud > 0.0 {
            // What a quiet voice was made louder by is for the noise beside it as well. People turn
            // the sound down by that, or up.
            removed += 10.0 * (new / loud).max(1e-3).log10();
        }
        // Below -100 dB of full scale it is silence that the file holds.
        (before > 1e-10 * count)
            .then(|| removed.clamp(0.0, settings.limit_db as f64).round() as f32)
    }
}

fn add(sum: &mut [f64; 3], more: [f64; 3]) {
    for (sum, more) in sum.iter_mut().zip(more) {
        *sum += more;
    }
}

/// The mean power of a frame.
fn power(samples: &[f32]) -> f64 {
    let sum = samples
        .iter()
        .map(|&sample| (sample as f64).powi(2))
        .sum::<f64>();
    sum / samples.len().max(1) as f64
}

/// Convert interleaved samples, each channel with its own converter, and append them to `out`.
fn convert(converters: &mut [Resampler], samples: &[f32], out: &mut Vec<f32>, end: bool) {
    let channels = converters.len();
    let begin = out.len();
    let mut channel_in = Vec::with_capacity(samples.len() / channels);
    for (channel, converter) in converters.iter_mut().enumerate() {
        channel_in.clear();
        channel_in.extend(samples.iter().skip(channel).step_by(channels));
        let mut frame = 0;
        let mut put = |sample| {
            let place = begin + frame * channels + channel;
            if out.len() <= place {
                out.resize(begin + (frame + 1) * channels, 0.0);
            }
            out[place] = sample;
            frame += 1;
        };
        converter.convert(&channel_in, &mut put);
        if end {
            converter.finish(&mut put);
        }
    }
}
