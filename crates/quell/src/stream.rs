//! Adapters that accept audio in chunks of any size.

use crate::denoiser::{Config, Denoiser, FrameInfo};
use crate::pcm;
use crate::voice::Peaks;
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
    ///
    /// Two recordings seldom begin at quite the same moment. With echo
    /// cancellation, the microphone therefore waits for the loudspeaker: the
    /// output comes another 200 ms later, and an echo may come up to 200 ms
    /// before the signal that it stems from, or up to a second after it.
    Aligned,
}

/// Frames that the microphone waits for the loudspeaker in a recording.
const LEAD: usize = 20;
/// In a live stream, sound of the loudspeaker that is still left over after this many frames of the
/// microphone was handed over too early, ...
const PATIENCE: usize = 100;
/// ... and if it is this many frames at least, all but one of them are dropped.
const SURPLUS: usize = 3;
/// Frames of the loudspeaker that wait at the most, 10 seconds.
const MOST: usize = 1000;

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
    /// What the loudspeaker plays, and how much of that has been used.
    played: Vec<f32>,
    used: usize,
    /// The fewest samples of it that were left over during the last frames,
    /// and how many frames those are.
    surplus: usize,
    watched: usize,
    /// Frames of the microphone that wait for the loudspeaker, how many have
    /// come since the start, and how many there may be.
    waiting: Vec<f32>,
    arrived: usize,
    lead: usize,
    ahead: usize,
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
        let lead = match alignment {
            Alignment::Aligned if config.echo_cancellation => LEAD,
            _ => 0,
        };
        let mut denoiser = Denoiser::new(config)?;
        denoiser.expect_echo_after(lead);
        let hop = denoiser.frame_size();
        Ok(Self {
            alignment,
            hop,
            pending: Vec::with_capacity(hop),
            played: Vec::new(),
            used: 0,
            surplus: usize::MAX,
            watched: 0,
            waiting: vec![0.0; lead * hop],
            arrived: 0,
            lead,
            ahead: 0,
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

    /// How many frames the echo has turned out to come before the signal of
    /// the loudspeaker that it stems from, if that became clear in the last
    /// call of [`process`](Self::process), and 0 otherwise. Such an echo is
    /// not removed. Hold the microphone back by so many frames more, and it
    /// is; see [`FrameInfo::echo_ahead`].
    pub fn echo_ahead(&self) -> usize {
        self.ahead
    }

    /// Total samples accepted so far.
    pub fn samples_in(&self) -> u64 {
        self.fed
    }

    /// Total samples produced so far.
    pub fn samples_out(&self) -> u64 {
        self.emitted
    }

    /// Say what the loudspeaker plays, so that its echo can be taken out of
    /// the microphone; see [`Denoiser::play`]. Any number of samples may be
    /// passed. They belong to the audio that is passed to
    /// [`process`](Self::process) next, sample for sample. If there are too
    /// few of them for a frame, the loudspeaker counts as silent during it,
    /// and they are used for the next one.
    ///
    /// Both signals have to run on the same clock. Does nothing unless
    /// [`Config::echo_cancellation`] is on.
    ///
    /// While a microphone is muted, go on passing its samples to
    /// [`process`](Self::process), as zeros. If you do not, or if some get
    /// lost, what is played no longer belongs to what is heard. In a live
    /// stream ([`Alignment::Streaming`]) that is put right: if 30 ms or more
    /// are left over all the time for a second, the oldest are dropped, so
    /// do not pass more than a second in advance there. And if the
    /// microphone stops, only the last 10 seconds are kept.
    ///
    /// ```
    /// use quell::{Alignment, Config, StreamDenoiser};
    ///
    /// let config = Config::new(48_000).echo_cancellation(true);
    /// let mut stream = StreamDenoiser::new(config, Alignment::Streaming).unwrap();
    /// let (from_far_end, microphone) = ([0.0f32; 1024], [0.0f32; 1024]);
    /// let mut to_far_end = Vec::new();
    /// stream.play(&from_far_end);
    /// stream.process(&microphone, &mut to_far_end);
    /// ```
    pub fn play(&mut self, audio: &[f32]) {
        if !self.denoiser.cancels_echo() {
            return;
        }
        self.make_room(audio.len());
        self.played.extend_from_slice(audio);
        self.limit();
    }

    /// The same as [`play`](Self::play) for 16-bit samples.
    pub fn play_i16(&mut self, audio: &[i16]) {
        if !self.denoiser.cancels_echo() {
            return;
        }
        self.make_room(audio.len());
        let start = self.played.len();
        self.played.resize(start + audio.len(), 0.0);
        pcm::i16_to_f32(audio, &mut self.played[start..]);
        self.limit();
    }

    /// Forget what has been used if there would not be room otherwise.
    fn make_room(&mut self, samples: usize) {
        if self.played.len() + samples > self.played.capacity() {
            self.played.drain(..self.used);
            self.used = 0;
        }
    }

    /// Forget what nobody waits for any more in a live stream.
    fn limit(&mut self) {
        let waiting = self.played.len() - self.used;
        if self.alignment == Alignment::Streaming && waiting > MOST * self.hop {
            self.used = self.played.len() - MOST * self.hop;
        }
    }

    /// Hand on what is played during the next frame.
    #[inline]
    fn play_frame(&mut self) {
        if let Some(frame) = self.played[self.used..].get(..self.hop) {
            self.denoiser.play(frame);
            self.used += self.hop;
        }
        if self.alignment == Alignment::Streaming {
            self.catch_up();
        }
    }

    /// If the microphone has missed something, what is played would come
    /// before its time from then on, or rather, its echo after it.
    #[inline]
    fn catch_up(&mut self) {
        self.surplus = self.surplus.min(self.played.len() - self.used);
        self.watched += 1;
        if self.watched < PATIENCE {
            return;
        }
        let frames = self.surplus / self.hop;
        if frames >= SURPLUS {
            self.used += (frames - 1) * self.hop;
        }
        (self.surplus, self.watched) = (usize::MAX, 0);
    }

    /// Let `frame` wait, and put the one that has waited long enough into
    /// `out`. Returns whether there is one.
    fn wait(&mut self, frame: &[f32], out: &mut [f32]) -> bool {
        let place = self.arrived % self.lead * self.hop;
        let place = &mut self.waiting[place..][..self.hop];
        out.copy_from_slice(place);
        place.copy_from_slice(frame);
        self.arrived += 1;
        self.arrived > self.lead
    }

    #[inline]
    fn run_frame(&mut self, frame: &[f32], out: &mut Vec<f32>) {
        if self.denoiser.end_priming() {
            // What waits now comes once more.
            self.arrived = 0;
        }
        self.play_frame();
        let start = out.len();
        out.resize(start + self.hop, 0.0);
        let info: FrameInfo = if self.lead == 0 {
            self.denoiser.process_frame(frame, &mut out[start..])
        } else if self.wait(frame, &mut out[start..]) {
            self.denoiser.process_frame_in_place(&mut out[start..])
        } else {
            out.truncate(start);
            return;
        };
        self.speech = info.speech_probability;
        if info.echo_ahead > 0 {
            self.ahead = self.lead + info.echo_ahead;
        }
        if self.skip > 0 {
            let drop = self.skip.min(self.hop);
            out.drain(start..start + drop);
            self.skip -= drop;
        }
        self.emitted += (out.len() - start) as u64;
    }

    /// Process the frame that has been collected.
    fn run_pending(&mut self, out: &mut Vec<f32>) {
        let mut frame = std::mem::take(&mut self.pending);
        self.run_frame(&frame, out);
        frame.clear();
        self.pending = frame;
    }

    /// Learn the noise floor from `audio` before the stream starts; see
    /// [`Denoiser::prime`]. When the audio is passed in several pieces, each
    /// should hold a whole number of frames, as the rest of a piece is not
    /// used. What was passed to [`play`](Self::play) before counts as played
    /// during it, so the way of an echo is learned as well.
    pub fn prime(&mut self, audio: &[f32]) {
        let frames = audio.chunks_exact(self.hop);
        let rest = frames.remainder().len();
        let mut waited = std::mem::take(&mut self.scratch_out);
        waited.resize(self.hop, 0.0);
        for frame in frames {
            self.play_frame();
            if self.lead == 0 {
                self.denoiser.prime(frame);
            } else if self.wait(frame, &mut waited) {
                self.denoiser.prime(&waited);
            }
        }
        self.scratch_out = waited;
        self.used = (self.used + rest).min(self.played.len());
    }

    /// Feed samples and append whatever output is ready to `out`. Returns the
    /// number of samples appended.
    pub fn process(&mut self, mut input: &[f32], out: &mut Vec<f32>) -> usize {
        let before = out.len();
        self.fed += input.len() as u64;
        self.ahead = 0;

        if !self.pending.is_empty() {
            let take = (self.hop - self.pending.len()).min(input.len());
            self.pending.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.pending.len() < self.hop {
                return 0;
            }
            self.run_pending(out);
        }

        while input.len() >= self.hop {
            let (frame, rest) = input.split_at(self.hop);
            self.run_frame(frame, out);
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
        while self.flush_frame(out) {}
        self.end(out, before)
    }

    /// Samples that have come out when all has.
    fn target(&self) -> u64 {
        match self.alignment {
            _ if self.fed == 0 => 0,
            Alignment::Streaming => self.fed + self.denoiser.latency_samples() as u64,
            Alignment::Aligned => self.fed,
        }
    }

    /// Push out another frame of what is still inside with silence. Returns
    /// whether there was one.
    fn flush_frame(&mut self, out: &mut Vec<f32>) -> bool {
        let some = !self.pending.is_empty() || self.emitted < self.target();
        if some {
            self.pending.resize(self.hop, 0.0);
            self.run_pending(out);
        }
        some
    }

    /// Drop what is too much after all has been pushed out since `out` was
    /// `before` samples long, and start anew.
    fn end(&mut self, out: &mut Vec<f32>, before: usize) -> usize {
        let excess = self.emitted.saturating_sub(self.target()) as usize;
        out.truncate(out.len() - excess.min(out.len() - before));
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
        self.played.clear();
        self.used = 0;
        (self.surplus, self.watched) = (usize::MAX, 0);
        self.arrived = 0;
        self.ahead = 0;
        self.skip = Self::initial_skip(self.alignment, &self.denoiser);
        self.fed = 0;
        self.emitted = 0;
        self.speech = 0.0;
    }
}

/// Suppression of the noise in each channel of interleaved audio.
///
/// The channels do not know of each other, with one exception. With
/// [`Config::voice_enhancement`] or [`Config::only_near`] they are taken for one voice recorded with
/// several microphones: all get the same gains at the same time, so that
/// nobody moves between left and right. The channel that is loudest at the
/// moment decides. Where every channel holds a voice of its own, as in many
/// recordings of calls, use a [`StreamDenoiser`] for each instead.
///
/// ```
/// use quell::{Alignment, Config, MultiChannelDenoiser};
///
/// // A recording of a call: the microphone left, the loudspeaker right.
/// let recording = vec![0.0f32; 2 * 16_000];
/// let config = Config::new(16_000);
/// let mut call =
///     MultiChannelDenoiser::with_loudspeaker(config, 2, Alignment::Aligned).unwrap();
/// let mut microphone = Vec::new();
/// call.process(&recording, &mut microphone);
/// call.finish(&mut microphone);
/// assert_eq!(microphone.len(), 16_000);
/// ```
#[derive(Debug)]
pub struct MultiChannelDenoiser {
    channels: Vec<StreamDenoiser>,
    /// Whether the input has one channel more, the last one, which is what
    /// the loudspeaker plays.
    loudspeaker: bool,
    /// Whether a voice is improved in all channels alike.
    linked: bool,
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
        let linked = (config.voice_enhancement || config.only_near) && channels > 1;
        let mut channels = (0..channels)
            .map(|_| StreamDenoiser::new(config.clone(), alignment))
            .collect::<Result<Vec<_>, _>>()?;
        if linked {
            for channel in &mut channels {
                channel.denoiser.link_voice();
            }
        }
        let planar_out = vec![Vec::new(); channels.len()];
        Ok(Self {
            channels,
            loudspeaker: false,
            linked,
            planar_in: Vec::new(),
            planar_out,
        })
    }

    /// The same for input whose last channel is what the loudspeaker plays,
    /// the others being microphones: the echo is taken out of them, and the
    /// output has one channel less than the input. This turns on
    /// [`Config::echo_cancellation`].
    pub fn with_loudspeaker(
        config: Config,
        channels: usize,
        alignment: Alignment,
    ) -> Result<Self, Error> {
        if channels < 2 {
            return Err(Error::InvalidConfig(
                "echo cancellation needs a microphone channel and one for the loudspeaker",
            ));
        }
        let config = config.echo_cancellation(true);
        let mut this = Self::new(config, channels - 1, alignment)?;
        this.loudspeaker = true;
        Ok(this)
    }

    /// Number of channels that come out.
    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// Number of channels that go in: as many as come out, and one more if
    /// the last one is that of the loudspeaker.
    pub fn input_channels(&self) -> usize {
        self.channels.len() + self.loudspeaker as usize
    }

    /// Cut the audio of one channel out of interleaved input.
    fn pick(&mut self, input: &[f32], channel: usize) {
        let step = self.input_channels();
        self.planar_in.clear();
        self.planar_in
            .extend(input.iter().skip(channel).step_by(step));
    }

    /// Hand on the channel of the loudspeaker, if the input has one.
    fn play_last(&mut self, input: &[f32]) {
        if self.loudspeaker {
            self.pick(input, self.channels.len());
            for channel in &mut self.channels {
                channel.play(&self.planar_in);
            }
        }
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

    /// How many frames the echo has turned out to come before the signal of
    /// the loudspeaker; see [`StreamDenoiser::echo_ahead`].
    pub fn echo_ahead(&self) -> usize {
        let ahead = self.channels.iter().map(StreamDenoiser::echo_ahead);
        ahead.max().unwrap_or(0)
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

    /// Improve the voice in the frame that each channel has just added to its
    /// output, which was `before` samples long, and learn from it.
    fn link(&mut self, before: usize) {
        let mut peaks = Peaks::default();
        for (channel, plane) in self.channels.iter().zip(&self.planar_out) {
            if plane.len() > before {
                channel.denoiser.look(&plane[before..], &mut peaks);
            }
        }
        let (first, others) = self.channels.split_first_mut().expect("there is one");
        let voice = &mut first.denoiser.voice;
        if let Some(course) = voice.course(&peaks) {
            for plane in &mut self.planar_out {
                course.apply(&mut plane[before..]);
            }
        }
        let mut heard = &first.denoiser.heard;
        for other in &*others {
            if other.denoiser.heard.louder(heard) {
                heard = &other.denoiser.heard;
            }
        }
        voice.follow(heard);
        for other in others {
            other.denoiser.voice.clone_from(voice);
        }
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
        let inputs = self.input_channels();
        assert_eq!(
            audio.len() % inputs,
            0,
            "audio must hold whole sample frames"
        );
        if inputs == 1 {
            return self.channels[0].prime(audio);
        }
        let piece = if self.linked {
            self.frame_size() * inputs
        } else {
            audio.len().max(1)
        };
        for audio in audio.chunks(piece) {
            self.play_last(audio);
            for c in 0..self.channels.len() {
                self.pick(audio, c);
                self.channels[c].prime(&self.planar_in);
                self.planar_out[c].clear();
            }
            if self.linked && audio.len() == piece {
                self.link(0);
            }
        }
    }

    /// Say what the loudspeaker plays, as one channel: its echo is taken out
    /// of every channel of the microphone; see [`StreamDenoiser::play`].
    ///
    /// # Panics
    /// If the loudspeaker is a channel of the input already; see
    /// [`with_loudspeaker`](Self::with_loudspeaker).
    pub fn play(&mut self, audio: &[f32]) {
        assert!(
            audio.is_empty() || !self.loudspeaker,
            "the input has a channel for the loudspeaker"
        );
        for channel in &mut self.channels {
            channel.play(audio);
        }
    }

    /// Feed interleaved samples (a whole number of sample frames) and append
    /// the ready interleaved output to `out`. Returns the samples appended.
    ///
    /// # Panics
    /// If `input.len()` is not a multiple of the channel count.
    pub fn process(&mut self, mut input: &[f32], out: &mut Vec<f32>) -> usize {
        let inputs = self.input_channels();
        assert_eq!(
            input.len() % inputs,
            0,
            "input must hold whole sample frames"
        );
        if inputs == 1 {
            return self.channels[0].process(input, out);
        }
        let mut written = 0;
        if self.linked {
            // One frame of all channels after the other.
            loop {
                let missing = self.frame_size() - self.channels[0].pending.len();
                if input.len() < missing * inputs {
                    break;
                }
                let (piece, rest) = input.split_at(missing * inputs);
                written += self.process_all(piece, out);
                input = rest;
            }
        }
        written + self.process_all(input, out)
    }

    fn process_all(&mut self, input: &[f32], out: &mut Vec<f32>) -> usize {
        self.play_last(input);
        for c in 0..self.channels.len() {
            self.pick(input, c);
            self.planar_out[c].clear();
            self.channels[c].process(&self.planar_in, &mut self.planar_out[c]);
        }
        if self.linked && !self.planar_out[0].is_empty() {
            self.link(0);
        }
        self.interleave(out)
    }

    /// End the stream and append the flushed interleaved audio to `out`.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> usize {
        if self.channels.len() == 1 {
            return self.channels[0].finish(out);
        }
        self.planar_out.iter_mut().for_each(Vec::clear);
        while self.linked {
            let before = self.planar_out[0].len();
            let mut some = false;
            for (channel, plane) in self.channels.iter_mut().zip(&mut self.planar_out) {
                some |= channel.flush_frame(plane);
            }
            if !some {
                break;
            }
            self.link(before);
        }
        for (channel, plane) in self.channels.iter_mut().zip(&mut self.planar_out) {
            while channel.flush_frame(plane) {}
            channel.end(plane, 0);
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
