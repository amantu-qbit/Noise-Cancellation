//! Adapters that accept audio in chunks of any size.

use crate::denoiser::{Config, Denoiser, FrameInfo};
use crate::pcm;
use crate::Error;

/// How output is aligned with input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Alignment {
    /// Live streaming: the output lags the input by
    /// [`Denoiser::latency_samples`]. [`StreamDenoiser::finish`] emits the
    /// remaining tail.
    #[default]
    Streaming,
    /// Offline processing: the latency is removed, so output sample `n`
    /// corresponds to input sample `n` and both have the same length after
    /// [`StreamDenoiser::finish`].
    Aligned,
}

/// A [`Denoiser`] for one mono stream that takes input of any length.
///
/// Samples are buffered until a full 10 ms frame is available. Buffers are
/// allocated once; steady-state processing does not allocate as long as the
/// caller reuses its output vector.
#[derive(Debug)]
pub struct StreamDenoiser {
    denoiser: Denoiser,
    alignment: Alignment,
    hop: usize,
    pending: Vec<f32>,
    /// Output samples still to be dropped at the start (aligned mode).
    skip: usize,
    fed: u64,
    emitted: u64,
    speech: f32,
    scratch_in: Vec<f32>,
    scratch_out: Vec<f32>,
}

impl StreamDenoiser {
    /// Create a streaming suppressor.
    pub fn new(config: Config, alignment: Alignment) -> Result<Self, Error> {
        let denoiser = Denoiser::new(config)?;
        let hop = denoiser.frame_size();
        Ok(Self {
            alignment,
            hop,
            pending: Vec::with_capacity(hop),
            skip: Self::initial_skip(alignment, &denoiser),
            denoiser,
            fed: 0,
            emitted: 0,
            speech: 0.0,
            scratch_in: Vec::new(),
            scratch_out: Vec::new(),
        })
    }

    fn initial_skip(alignment: Alignment, denoiser: &Denoiser) -> usize {
        match alignment {
            Alignment::Streaming => 0,
            Alignment::Aligned => denoiser.latency_samples(),
        }
    }

    /// The wrapped frame-level suppressor.
    pub fn denoiser(&self) -> &Denoiser {
        &self.denoiser
    }

    /// Mutable access to the wrapped suppressor, e.g. to change settings.
    pub fn denoiser_mut(&mut self) -> &mut Denoiser {
        &mut self.denoiser
    }

    /// Samples per internal frame.
    pub fn frame_size(&self) -> usize {
        self.hop
    }

    /// Speech probability of the most recent frame processed.
    pub fn speech_probability(&self) -> f32 {
        self.speech
    }

    /// Total samples accepted so far.
    pub fn samples_in(&self) -> u64 {
        self.fed
    }

    /// Total samples produced so far.
    pub fn samples_out(&self) -> u64 {
        self.emitted
    }

    #[inline]
    fn run_frame(&mut self, frame: Option<&[f32]>, out: &mut Vec<f32>) {
        let start = out.len();
        out.resize(start + self.hop, 0.0);
        let info: FrameInfo = match frame {
            Some(frame) => self.denoiser.process_frame(frame, &mut out[start..]),
            None => self
                .denoiser
                .process_frame(&self.pending, &mut out[start..]),
        };
        self.speech = info.speech_probability;
        if self.skip > 0 {
            let drop = self.skip.min(self.hop);
            out.drain(start..start + drop);
            self.skip -= drop;
        }
        self.emitted += (out.len() - start) as u64;
    }

    /// Learn the noise floor from `audio` before the stream starts; see
    /// [`Denoiser::prime`]. When the audio is passed in several pieces, each
    /// should hold a whole number of frames, as the rest of a piece is not
    /// used.
    pub fn prime(&mut self, audio: &[f32]) {
        self.denoiser.prime(audio);
    }

    /// Feed samples and append whatever output is ready to `out`. Returns the
    /// number of samples appended.
    pub fn process(&mut self, mut input: &[f32], out: &mut Vec<f32>) -> usize {
        let before = out.len();
        self.fed += input.len() as u64;

        if !self.pending.is_empty() {
            let take = (self.hop - self.pending.len()).min(input.len());
            self.pending.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.pending.len() < self.hop {
                return 0;
            }
            self.run_frame(None, out);
            self.pending.clear();
        }

        while input.len() >= self.hop {
            let (frame, rest) = input.split_at(self.hop);
            self.run_frame(Some(frame), out);
            input = rest;
        }
        self.pending.extend_from_slice(input);
        out.len() - before
    }

    /// Feed 16-bit samples and append the ready output to `out`. Returns the
    /// number of samples appended.
    pub fn process_i16(&mut self, input: &[i16], out: &mut Vec<i16>) -> usize {
        let mut fin = std::mem::take(&mut self.scratch_in);
        let mut fout = std::mem::take(&mut self.scratch_out);
        fin.clear();
        fin.resize(input.len(), 0.0);
        pcm::i16_to_f32(input, &mut fin);
        fout.clear();
        let n = self.process(&fin, &mut fout);
        out.extend(fout.iter().map(|&s| pcm::sample_to_i16(s)));
        self.scratch_in = fin;
        self.scratch_out = fout;
        n
    }

    /// End the stream: flush buffered audio into `out` and reset for reuse.
    ///
    /// In [`Alignment::Aligned`] mode the total output then equals the total
    /// input; in [`Alignment::Streaming`] mode it is longer by the delay, the
    /// extra samples being the tail that was still inside the engine.
    /// Returns the number of samples appended.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> usize {
        let before = out.len();
        let target = match self.alignment {
            Alignment::Streaming => self.fed + self.denoiser.latency_samples() as u64,
            Alignment::Aligned => self.fed,
        };
        if self.fed > 0 {
            if !self.pending.is_empty() {
                self.pending.resize(self.hop, 0.0);
                self.run_frame(None, out);
                self.pending.clear();
            }
            // Silence pushes out what is still inside.
            while self.emitted < target {
                self.pending.resize(self.hop, 0.0);
                self.run_frame(None, out);
                self.pending.clear();
            }
            let excess = self.emitted.saturating_sub(target) as usize;
            out.truncate(out.len() - excess.min(out.len() - before));
        }
        self.reset();
        out.len() - before
    }

    /// End the stream, writing the flushed audio as 16-bit samples.
    pub fn finish_i16(&mut self, out: &mut Vec<i16>) -> usize {
        let mut fout = std::mem::take(&mut self.scratch_out);
        fout.clear();
        let n = self.finish(&mut fout);
        out.extend(fout.iter().map(|&s| pcm::sample_to_i16(s)));
        self.scratch_out = fout;
        n
    }

    /// Drop all state and start a new stream.
    pub fn reset(&mut self) {
        self.denoiser.reset();
        self.pending.clear();
        self.skip = Self::initial_skip(self.alignment, &self.denoiser);
        self.fed = 0;
        self.emitted = 0;
        self.speech = 0.0;
    }
}

/// Independent suppression of each channel of interleaved audio.
#[derive(Debug)]
pub struct MultiChannelDenoiser {
    channels: Vec<StreamDenoiser>,
    planar_in: Vec<f32>,
    planar_out: Vec<Vec<f32>>,
}

impl MultiChannelDenoiser {
    /// Create one suppressor per channel.
    pub fn new(config: Config, channels: usize, alignment: Alignment) -> Result<Self, Error> {
        if channels == 0 || channels > 64 {
            return Err(Error::InvalidConfig(
                "channel count must be between 1 and 64",
            ));
        }
        let channels = (0..channels)
            .map(|_| StreamDenoiser::new(config.clone(), alignment))
            .collect::<Result<Vec<_>, _>>()?;
        let planar_out = vec![Vec::new(); channels.len()];
        Ok(Self {
            channels,
            planar_in: Vec::new(),
            planar_out,
        })
    }

    /// Number of channels.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Change the attenuation limit of every channel; takes effect from the
    /// next frame.
    pub fn set_attenuation_limit_db(&mut self, db: f32) -> Result<(), Error> {
        for channel in &mut self.channels {
            channel.denoiser_mut().set_attenuation_limit_db(db)?;
        }
        Ok(())
    }

    /// Highest speech probability across channels for the latest frame.
    pub fn speech_probability(&self) -> f32 {
        self.channels
            .iter()
            .map(|c| c.speech_probability())
            .fold(0.0, f32::max)
    }

    /// Total sample frames accepted so far.
    pub fn frames_in(&self) -> u64 {
        self.channels[0].samples_in()
    }

    fn interleave(&mut self, out: &mut Vec<f32>) -> usize {
        let n = self.planar_out[0].len();
        debug_assert!(self.planar_out.iter().all(|c| c.len() == n));
        if n == 0 {
            // Less than a frame has been collected so far.
            return 0;
        }
        let ch = self.channels.len();
        let start = out.len();
        out.resize(start + n * ch, 0.0);
        for (c, plane) in self.planar_out.iter().enumerate() {
            for (dst, &s) in out[start + c..].iter_mut().step_by(ch).zip(plane.iter()) {
                *dst = s;
            }
        }
        n * ch
    }

    /// Samples per internal frame, for one channel.
    pub fn frame_size(&self) -> usize {
        self.channels[0].frame_size()
    }

    /// Learn the noise floor of every channel from interleaved `audio`
    /// before the stream starts; see [`Denoiser::prime`]. When the audio is
    /// passed in several pieces, each should hold a whole number of frames
    /// for every channel, as the rest of a piece is not used.
    ///
    /// # Panics
    /// If `audio.len()` is not a multiple of the channel count.
    pub fn prime(&mut self, audio: &[f32]) {
        let ch = self.channels.len();
        assert_eq!(audio.len() % ch, 0, "audio must hold whole sample frames");
        if ch == 1 {
            return self.channels[0].prime(audio);
        }
        for (c, channel) in self.channels.iter_mut().enumerate() {
            self.planar_in.clear();
            self.planar_in.extend(audio.iter().skip(c).step_by(ch));
            channel.prime(&self.planar_in);
        }
    }

    /// Feed interleaved samples (a whole number of sample frames) and append
    /// the ready interleaved output to `out`. Returns the samples appended.
    ///
    /// # Panics
    /// If `input.len()` is not a multiple of the channel count.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) -> usize {
        let ch = self.channels.len();
        assert_eq!(input.len() % ch, 0, "input must hold whole sample frames");
        if ch == 1 {
            return self.channels[0].process(input, out);
        }
        let frames = input.len() / ch;
        for (c, channel) in self.channels.iter_mut().enumerate() {
            self.planar_in.clear();
            self.planar_in
                .extend(input.iter().skip(c).step_by(ch).take(frames));
            self.planar_out[c].clear();
            channel.process(&self.planar_in, &mut self.planar_out[c]);
        }
        self.interleave(out)
    }

    /// End the stream and append the flushed interleaved audio to `out`.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> usize {
        if self.channels.len() == 1 {
            return self.channels[0].finish(out);
        }
        for (c, channel) in self.channels.iter_mut().enumerate() {
            self.planar_out[c].clear();
            channel.finish(&mut self.planar_out[c]);
        }
        self.interleave(out)
    }

    /// Drop all state and start a new stream.
    pub fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.reset();
        }
    }
}
