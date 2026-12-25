//! The frame-level noise suppressor.

use crate::echo::{EchoCanceller, Hints, Residual, Task, Through};
use crate::fastmath::db_to_amplitude;
use crate::neural::{self, NeuralSuppressor};
use crate::pcm;
use crate::spectral::{self, sum, sum_by, StatSuppressor};
use crate::stft::{self, Plan, Stft};
use crate::voice::{self, Heard, LearnedVoice, Peaks, Voice};
use crate::Error;
use std::sync::OnceLock;

/// Frames whose mean bin power is below this are digital silence: they are
/// passed through and do not disturb the noise estimate.
const SILENCE_POWER: f32 = 1e-14;

/// Static gains applied to the two lowest bins (0 and 50 Hz) when the high-pass
/// option is on: cuts rumble without touching the fundamental of a low
/// voice. A constant offset comes out 16 dB lower, not gone: the window
/// spreads it over more bins than these two.
const HIGH_PASS: [f32; 2] = [0.0, 0.5];

/// The buffers a frame is worked on in are cut from one block of scratch
/// memory on multiples of this many floats, so that each starts on a cache
/// line.
const ALIGN: usize = 16;

/// Where more than this is always let through of the input, 40 dB below it,
/// an echo could be heard in that part.
const AUDIBLE: f32 = 0.01;

/// What is louder than this share of a predicted echo is no rest of it: at
/// least 15 dB are taken out of an echo.
const REST: f32 = 0.03;

const fn aligned(len: usize) -> usize {
    len.next_multiple_of(ALIGN)
}

/// Floats of scratch memory that one frame of `hop` samples is worked on in
/// when its transform has `size` points: the spectrum, its power, the gains,
/// a frame of samples, and what the transform and the suppressor borrow.
const fn scratch_len(hop: usize, size: usize) -> usize {
    let bins = size / 2 + 1;
    4 * aligned(bins)
        + aligned(hop)
        + aligned(stft::scratch_len(size))
        + aligned(spectral::scratch_len(bins))
}

/// Up to 48 kHz the scratch memory is taken from the stack, where every
/// stream on a thread shares it and it stays in the cache: 9 KiB up to
/// 16 kHz, 18 KiB up to 32 kHz and 27 KiB up to 48 kHz. Streams at higher
/// rates carry their own.
const STACK_SMALL: usize = scratch_len(160, 320);
const STACK_MEDIUM: usize = scratch_len(320, 640);
const STACK_LARGE: usize = scratch_len(480, 960);

/// Scratch memory on the stack.
#[repr(align(64))]
struct OnStack<const LEN: usize>([f32; LEN]);

/// How speech is told from noise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Model {
    /// A small neural network that has learned what speech sounds like. It
    /// removes most kinds of noise, sudden and changing ones such as typing,
    /// music or a dog included, but not other voices. Output is delayed by
    /// 20 ms.
    #[default]
    Neural,
    /// Signal statistics: whatever is steadier than speech is noise. This
    /// removes hum, hiss, fans and engines, not typing or music, at a
    /// fraction of the cost. Output is delayed by 10 ms.
    Statistical,
}

impl Model {
    /// Every model, the default one first.
    pub const ALL: [Model; 2] = [Model::Neural, Model::Statistical];

    /// The name used on command lines and in requests, which
    /// [`from_str`](std::str::FromStr) reads back.
    pub fn name(self) -> &'static str {
        match self {
            Model::Neural => "neural",
            Model::Statistical => "statistical",
        }
    }

    /// Frames of 10 ms by which output is behind input.
    pub const fn latency_frames(self) -> usize {
        match self {
            Model::Neural => 1 + neural::AHEAD,
            Model::Statistical => 1,
        }
    }

    /// The most that noise is attenuated, in dB, unless a [`Config`] says
    /// otherwise. The neural model may remove practically all of it. The
    /// statistical one makes mistakes that would stand out against silence,
    /// so it leaves enough to cover them.
    pub const fn default_attenuation_limit_db(self) -> f32 {
        match self {
            Model::Neural => 60.0,
            Model::Statistical => 24.0,
        }
    }
}

impl std::fmt::Display for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(self.name())
    }
}

impl std::str::FromStr for Model {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self, Error> {
        let known = Model::ALL.into_iter().find(|m| m.name() == name);
        known.ok_or(Error::InvalidConfig("model must be neural or statistical"))
    }
}

/// Settings for a [`Denoiser`].
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Sample rate in Hz. 8, 16, 24, 32, 44.1 and 48 kHz are the common
    /// choices; any multiple of 100 Hz from 8 kHz to 192 kHz works.
    pub sample_rate: u32,
    /// How speech is told from noise.
    pub model: Model,
    /// The most that noise is attenuated, in dB, from 0 to 100. Lower values
    /// leave more of the background in place. `None` stands for what suits
    /// the model, [`Model::default_attenuation_limit_db`].
    pub attenuation_limit_db: Option<f32>,
    /// Cut rumble below roughly 50 Hz, and most of a constant offset.
    pub high_pass: bool,
    /// Take the echo of a loudspeaker out of the microphone. What it plays
    /// has to be passed to [`Denoiser::play`]. This costs 200 KiB per stream,
    /// and hardly any time while nothing is played.
    ///
    /// The neural model has a network of its own for this, which has learned
    /// what is left of an echo. Where there is none it keeps slightly less of
    /// a voice than the other one, so turn this on only where a loudspeaker
    /// can be heard.
    pub echo_cancellation: bool,
    /// Make the voice sound better, whatever microphone it comes through. The
    /// denoiser learns how this voice sounds while somebody speaks, and
    ///
    /// * corrects its tone: a boomy, muffled, thin or harsh one comes closer
    ///   to what voices naturally sound like, by up to 8 dB in each band. A
    ///   good microphone stays almost as it is, and so does whispering;
    /// * brings it to a comfortable level, -20 dBFS while somebody speaks, by
    ///   up to 18 dB more or 12 dB less, and soft syllables a little closer
    ///   to loud ones. With the statistical model it is 10 dB more at the
    ///   most, because that takes typing for speech;
    /// * softens sharp s sounds;
    /// * keeps every sample 1 dB below full scale.
    ///
    /// The level is right after about three seconds of speech, the tone after
    /// about ten. Output comes no later than without this.
    ///
    /// In a pause, nothing is lifted. This voice may be 8 dB softer for a
    /// while and is still lifted. Others in the room are lifted only if they
    /// come close to that, or if they talk for more than some ten seconds
    /// while it is silent: then they cannot be told from the same voice
    /// through a microphone that has become much quieter. So call
    /// [`Denoiser::reset`] after a change of microphone, and it need not wait
    /// for that.
    ///
    /// This is made for one voice per stream. Several people at one
    /// microphone share one correction.
    pub voice_enhancement: bool,
    /// Let only the voice at the microphone through. The denoiser learns how
    /// loud it is, and while nothing comes within 7 dB of that for half a
    /// second, the output goes silent: other people in the room, a television
    /// or a song in the background are gone in the pauses of this voice, if
    /// they are well softer than it. While it speaks, they can be heard behind
    /// it as before.
    ///
    /// The price: somebody who suddenly whispers or leans far back is cut off,
    /// and a word that begins very softly can lose a little of its beginning.
    /// If soft speech goes on for some 30 seconds, it is taken for this voice.
    ///
    /// Nothing is held back before half a second of speech has been heard. The
    /// output comes no later than without this. It works best with the neural
    /// model, as the other one lets more sounds through that are no speech.
    pub only_near: bool,
}

impl Config {
    /// Default settings for `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            model: Model::default(),
            attenuation_limit_db: None,
            high_pass: true,
            echo_cancellation: false,
            voice_enhancement: false,
            only_near: false,
        }
    }

    /// Set how speech is told from noise.
    pub fn model(mut self, model: Model) -> Self {
        self.model = model;
        self
    }

    /// Set the attenuation limit in dB.
    pub fn attenuation_limit_db(mut self, db: f32) -> Self {
        self.attenuation_limit_db = Some(db);
        self
    }

    /// Enable or disable the high-pass filter.
    pub fn high_pass(mut self, on: bool) -> Self {
        self.high_pass = on;
        self
    }

    /// Enable or disable echo cancellation.
    pub fn echo_cancellation(mut self, on: bool) -> Self {
        self.echo_cancellation = on;
        self
    }

    /// Enable or disable voice enhancement.
    pub fn voice_enhancement(mut self, on: bool) -> Self {
        self.voice_enhancement = on;
        self
    }

    /// Let only the voice at the microphone through, or everybody's.
    pub fn only_near(mut self, on: bool) -> Self {
        self.only_near = on;
        self
    }

    /// The part of the input that is always let through.
    fn floor_gain(&self) -> Result<f32, Error> {
        let default = self.model.default_attenuation_limit_db();
        let limit = self.attenuation_limit_db.unwrap_or(default);
        if !(0.0..=100.0).contains(&limit) {
            return Err(Error::InvalidConfig(
                "attenuation_limit_db must be between 0 and 100",
            ));
        }
        Ok(db_to_amplitude(-limit))
    }

    /// Whether what is left of an echo has to be estimated when `floor` of
    /// the input is always let through.
    fn estimate_echo(&self, floor: f32) -> bool {
        self.model == Model::Statistical || floor > AUDIBLE
    }
}

/// What the suppressor learned about one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct FrameInfo {
    /// Probability, from 0 to 1, that the frame contains speech.
    pub speech_probability: f32,
    /// By how many frames more the microphone has to be held back, because
    /// the echo turned out to come before the loudspeaker signal that it
    /// stems from: nothing can be done about an echo that comes first. Add
    /// this to what it is held back by already. It is at most 4 at a time,
    /// and more than 5 in total are never needed.
    ///
    /// Said in the frame that makes it clear, and 0 otherwise. As long as
    /// nobody acts on it, it is said again several times a second. Only
    /// somebody who records what the loudspeaker plays needs this: whoever
    /// plays it knows it early enough. See [`Denoiser::play`].
    ///
    /// Do not act on it while people hear themselves from the loudspeaker.
    /// Their own voice then looks like an echo that comes too early, and
    /// once the microphone is held back, it is taken out as one.
    pub echo_ahead: usize,
}

/// Which compiled variant of the per-frame code runs on this CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kernel {
    Portable,
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

/// The variants for the frame and for the network that this processor runs
/// best. The environment variable `QUELL_SIMD` can rule some out: `avx2`
/// stops there, `off` leaves what every processor of the kind has.
pub(crate) fn kernels() -> (Kernel, neural::Kernel) {
    static KERNELS: OnceLock<(Kernel, neural::Kernel)> = OnceLock::new();
    *KERNELS.get_or_init(|| {
        let limit = std::env::var_os("QUELL_SIMD").unwrap_or_default();
        if limit == "off" || limit == "portable" || limit == "0" {
            return (Kernel::Portable, neural::Kernel::Base);
        }
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            let network = if std::arch::is_x86_feature_detected!("avx512f") && limit != "avx2" {
                neural::Kernel::Avx512
            } else if std::arch::is_x86_feature_detected!("fma") {
                neural::Kernel::Avx2
            } else {
                neural::Kernel::Base
            };
            return (Kernel::Avx2, network);
        }
        (Kernel::Portable, neural::Kernel::Base)
    })
}

/// Name of the widest instruction set the engine uses on this processor.
pub fn simd_backend() -> &'static str {
    match kernels() {
        #[cfg(target_arch = "x86_64")]
        (_, neural::Kernel::Avx512) => "avx512",
        #[cfg(target_arch = "x86_64")]
        (Kernel::Avx2, _) => "avx2",
        _ => {
            if cfg!(target_arch = "aarch64") {
                "neon"
            } else if cfg!(target_arch = "x86_64") {
                "sse2"
            } else {
                "portable"
            }
        }
    }
}

#[derive(Debug)]
enum Suppressor {
    Neural(NeuralSuppressor),
    Statistical(StatSuppressor),
}

/// What takes the echo of a loudspeaker out.
#[derive(Debug)]
struct Echo {
    canceller: EchoCanceller,
    hints: Hints,
    residual: Residual,
    /// How much the neural model may let through of the frame that comes out
    /// next.
    through: Through,
}

impl Echo {
    fn new(plan: std::sync::Arc<Plan>) -> Self {
        Self {
            canceller: EchoCanceller::new(plan, kernels().1),
            hints: Hints::NONE,
            residual: Residual::new(),
            through: Through::ALL,
        }
    }

    fn reset(&mut self) {
        self.canceller.reset();
        self.residual = Residual::new();
        self.through = Through::ALL;
    }
}

/// Real-time noise suppressor for one mono stream.
///
/// Audio is processed in frames of exactly 10 ms ([`Denoiser::frame_size`]
/// samples). Output is delayed by one or two frames, depending on the
/// [`Model`]. After construction the processing calls never allocate, lock
/// or make system calls, so a `Denoiser` can be driven from a real-time
/// audio thread.
///
/// ```
/// use quell::{Config, Denoiser};
///
/// let mut denoiser = Denoiser::new(Config::new(16_000)).unwrap();
/// let input = vec![0.0f32; denoiser.frame_size()];
/// let mut output = vec![0.0f32; denoiser.frame_size()];
/// let info = denoiser.process_frame(&input, &mut output);
/// assert!(info.speech_probability < 0.5);
/// ```
#[derive(Debug)]
pub struct Denoiser {
    config: Config,
    stft: Stft,
    /// Works on the microphone before anything else does.
    echo: Option<Box<Echo>>,
    /// See [`expect_echo`](Self::expect_echo).
    expects_echo: bool,
    suppressor: Suppressor,
    /// Works on what the suppressor lets through.
    pub(crate) voice: Voice,
    /// See [`link_voice`](Self::link_voice).
    linked: bool,
    pub(crate) heard: Heard,
    /// Scratch memory of a stream whose frames are too large for the stack;
    /// empty otherwise.
    scratch: Box<[f32]>,
    kernel: Kernel,
    /// Whether what is left of an echo has to be estimated: the statistical
    /// model cannot do without, and what the neural one lets through of its
    /// input is free of echo only then.
    estimate_echo: bool,
    /// Set while [`prime`](Self::prime) has the analysis state in use.
    priming: bool,
}

impl Denoiser {
    /// Create a suppressor.
    pub fn new(config: Config) -> Result<Self, Error> {
        let floor = config.floor_gain()?;
        let plan = Plan::get(config.sample_rate)?;
        let bins = plan.bins();
        let need = scratch_len(plan.hop(), plan.transform_size());
        let mut voice = Voice::new(
            &plan,
            config.voice_enhancement,
            config.model == Model::Neural,
        );
        voice.only_near(config.only_near);
        Ok(Self {
            echo: config
                .echo_cancellation
                .then(|| Box::new(Echo::new(plan.clone()))),
            expects_echo: true,
            voice,
            linked: false,
            heard: Heard::NOTHING,
            stft: Stft::new(plan),
            suppressor: match config.model {
                Model::Neural => {
                    let echo = config.echo_cancellation;
                    Suppressor::Neural(NeuralSuppressor::new(bins, floor, kernels().1, echo))
                }
                Model::Statistical => Suppressor::Statistical(StatSuppressor::new(bins, floor)),
            },
            scratch: if need > STACK_LARGE {
                vec![0.0; need].into_boxed_slice()
            } else {
                Box::default()
            },
            kernel: kernels().0,
            estimate_echo: config.estimate_echo(floor),
            priming: false,
            config,
        })
    }

    /// The settings this suppressor was built with.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    /// Samples per frame (10 ms of audio).
    #[inline]
    pub fn frame_size(&self) -> usize {
        self.stft.plan().hop()
    }

    /// Delay between input and output, in samples: 20 ms with the neural
    /// model, 10 ms with the statistical one.
    #[inline]
    pub fn latency_samples(&self) -> usize {
        self.config.model.latency_frames() * self.frame_size()
    }

    /// Change the attenuation limit while running.
    pub fn set_attenuation_limit_db(&mut self, db: f32) -> Result<(), Error> {
        let config = self.config.clone().attenuation_limit_db(db);
        let floor = config.floor_gain()?;
        match &mut self.suppressor {
            Suppressor::Neural(net) => net.set_floor_gain(floor),
            Suppressor::Statistical(stat) => stat.set_floor_gain(floor),
        }
        self.estimate_echo = config.estimate_echo(floor);
        self.config = config;
        Ok(())
    }

    /// Whether what the loudspeaker plays matters.
    pub(crate) fn cancels_echo(&self) -> bool {
        self.echo.is_some()
    }

    /// The microphone is held back by `frames` frames, so the echo will come
    /// so much later. Has to be said before the first frame.
    pub(crate) fn expect_echo_after(&mut self, frames: usize) {
        if let Some(echo) = &mut self.echo {
            echo.canceller.expect_after(frames);
        }
    }

    /// Whether the microphone hears what the loudspeaker plays, as far as
    /// that is known by now. It does not if somebody wears headphones, and
    /// the models then work as if nothing were played: what others say at the
    /// same time would cost pieces of the voice otherwise.
    ///
    /// Always `false` unless [`Config::echo_cancellation`] is on. Before
    /// anything has been played it is what was
    /// [expected](Self::expect_echo).
    pub fn finds_echo(&self) -> bool {
        let echo = self.echo.as_ref();
        echo.is_some_and(|echo| echo.canceller.finds_echo())
    }

    /// Say whether an echo is to be expected, if you know it: because of what
    /// [`finds_echo`](Self::finds_echo) said at the end of the last call with
    /// the same devices, or because somebody wears headphones.
    ///
    /// This holds until the sound shows what is true. That takes two or three
    /// seconds in which something is played where an echo was expected and
    /// does not come, and one or two where one comes that nobody expected; its
    /// first words get through then. So a denoiser expects an echo unless it
    /// is told otherwise.
    ///
    /// The denoiser begins with it again after a [`reset`](Self::reset), and
    /// when echo cancellation is turned on.
    pub fn expect_echo(&mut self, there: bool) {
        self.expects_echo = there;
        if let Some(echo) = &mut self.echo {
            echo.canceller.expect(there);
        }
    }

    /// Turn the cut of rumble below 50 Hz on or off while running.
    pub fn set_high_pass(&mut self, on: bool) {
        self.config.high_pass = on;
    }

    /// Turn echo cancellation on or off while running. This takes 200 KiB
    /// from the heap or gives them back, so it is not for a real-time audio
    /// thread. While nothing is played it costs hardly any time, so there is
    /// no need to turn it off in the pauses of a call.
    ///
    /// The neural model goes over to another network, which has to find its
    /// way into the stream first: expect a second in which it removes too
    /// much or too little. Where that matters, let a second denoiser listen
    /// in for a while before it takes over.
    pub fn set_echo_cancellation(&mut self, on: bool) {
        self.config.echo_cancellation = on;
        if on != self.echo.is_some() {
            self.echo = on.then(|| {
                let mut echo = Echo::new(self.stft.plan().clone());
                echo.canceller.expect(self.expects_echo);
                if self.kernel == Kernel::Portable {
                    echo.canceller.set_kernel(neural::Kernel::Base);
                }
                Box::new(echo)
            });
            if let Suppressor::Neural(net) = &mut self.suppressor {
                net.set_echo(on);
            }
        }
    }

    /// Turn voice enhancement on or off while running; it fades in or out
    /// within 100 ms. What has been learned about the voice is kept. This may
    /// be called on a real-time audio thread.
    pub fn set_voice_enhancement(&mut self, on: bool) {
        self.config.voice_enhancement = on;
        self.voice.turn(on);
    }

    /// Let only the voice at the microphone through, or everybody's again; see
    /// [`Config::only_near`]. How loud the voice is has to be learned first if
    /// neither this nor voice enhancement was on. This may be called on a
    /// real-time audio thread.
    pub fn set_only_near(&mut self, on: bool) {
        self.config.only_near = on;
        self.voice.only_near(on);
    }

    /// Let nothing leave above full scale, also without voice enhancement,
    /// which stays 1 dB below it anyway. Where a microphone has cut a voice
    /// off, what is left of it without the noise can reach further than what
    /// came in, by up to 3 dB, and whoever plays it would cut it off again.
    /// This turns it down for a moment instead. It is off at first, and then
    /// the output is exactly what the model makes of the input. This may be
    /// called on a real-time audio thread.
    pub fn set_ceiling(&mut self, on: bool) {
        self.voice.hold_ceiling(on);
    }

    /// What voice enhancement has learned about the voice so far. Together with
    /// [`set_voice`](Self::set_voice) this lets another denoiser take over in
    /// the middle of a stream without a jump in tone or level. Neither of them
    /// takes memory from the heap.
    pub fn voice(&self) -> LearnedVoice {
        LearnedVoice {
            voice: self.voice.clone(),
            sample_rate: self.config.sample_rate,
        }
    }

    /// Go on with what another denoiser has learned about the voice. It may
    /// have another model. At another sample rate its figures mean nothing, and
    /// this does nothing. For a stream that begins anew, see
    /// [`LearnedVoice::for_later`].
    pub fn set_voice(&mut self, learned: &LearnedVoice) {
        if learned.sample_rate == self.config.sample_rate {
            self.voice.go_on_from(&learned.voice);
        }
    }

    /// Several channels are to be treated alike, so somebody else is going to
    /// combine what is `heard` in each of them, and to limit the peaks.
    pub(crate) fn link_voice(&mut self) {
        self.linked = true;
    }

    /// Raise `peaks` to those of the frame that has just come out.
    pub(crate) fn look(&self, frame: &[f32], peaks: &mut Peaks) {
        voice::look(frame, self.stft.overlap(), peaks);
    }

    /// Run the portable code path even when a faster one is available.
    /// For tests and benchmarks.
    #[doc(hidden)]
    pub fn force_portable(&mut self) {
        self.kernel = Kernel::Portable;
        if let Suppressor::Neural(net) = &mut self.suppressor {
            net.set_kernel(neural::Kernel::Base);
        }
        if let Some(echo) = &mut self.echo {
            echo.canceller.set_kernel(neural::Kernel::Base);
        }
    }

    /// Forget everything about the stream: buffered audio and what was
    /// learned from it.
    pub fn reset(&mut self) {
        self.stft.reset();
        if let Some(echo) = &mut self.echo {
            echo.reset();
            echo.canceller.expect(self.expects_echo);
        }
        match &mut self.suppressor {
            Suppressor::Neural(net) => net.reset(),
            Suppressor::Statistical(stat) => stat.reset(),
        }
        self.voice.reset(self.stft.plan());
        self.heard = Heard::NOTHING;
        self.priming = false;
    }

    /// Learn the noise floor from `audio` without producing any output.
    ///
    /// A new stream is assumed to open with background noise alone, which
    /// costs the first syllable if somebody is already speaking. Where the
    /// opening seconds are at hand before they must be played, as with a
    /// file, pass them here first and then process them as usual: the
    /// suppressor then starts with a settled noise profile. Audio captured
    /// earlier from the same source serves as well. A few seconds are
    /// enough.
    ///
    /// The audio may be passed in consecutive pieces over several calls;
    /// only whole frames of each piece are used. Call this before the first
    /// frame or right after [`reset`](Self::reset): priming in the middle of
    /// a stream interrupts it.
    ///
    /// To learn the way of an echo at the same time, pass one frame at a
    /// time, each after what was played during it ([`play`](Self::play)).
    pub fn prime(&mut self, audio: &[f32]) {
        let hop = self.frame_size();
        if !self.priming {
            self.forget_audio();
            self.priming = true;
        }
        for frame in audio.chunks_exact(hop) {
            self.dispatch(Io::Observe(frame));
        }
    }

    /// Say what the loudspeaker plays during the next frame of the
    /// microphone, so that its echo can be taken out of that. Pass one frame
    /// here before every frame that is processed; where none is passed, the
    /// loudspeaker counts as silent. Mix several loudspeaker channels to one.
    ///
    /// The sound may reach the microphone up to 1.2 seconds later; the
    /// canceller finds out when. It must not reach it earlier, so hand over
    /// the signal at the latest when it is played. If that is not in your
    /// hands, [`FrameInfo::echo_ahead`] tells when it happens.
    ///
    /// Both signals have to run on the same clock. A difference of up to
    /// about 100 parts in a million does little harm, as long as you keep
    /// the frames of both together; two sound cards differ by as much.
    ///
    /// Does nothing unless [`Config::echo_cancellation`] is on.
    ///
    /// ```
    /// use quell::{Config, Denoiser};
    ///
    /// let config = Config::new(16_000).echo_cancellation(true);
    /// let mut denoiser = Denoiser::new(config).unwrap();
    /// let from_far_end = [0.0f32; 160];
    /// let microphone = [0.0f32; 160];
    /// let mut to_far_end = [0.0f32; 160];
    /// denoiser.play(&from_far_end);
    /// denoiser.process_frame(&microphone, &mut to_far_end);
    /// ```
    ///
    /// # Panics
    /// If the slice is not exactly one frame long.
    #[inline]
    pub fn play(&mut self, frame: &[f32]) {
        assert_eq!(frame.len(), self.frame_size(), "must be exactly one frame");
        if self.echo.is_some() {
            self.dispatch(Io::Play(frame));
        }
    }

    /// The same as [`play`](Self::play) for 16-bit PCM.
    ///
    /// # Panics
    /// If the slice is not exactly one frame long.
    #[inline]
    pub fn play_i16(&mut self, frame: &[i16]) {
        assert_eq!(frame.len(), self.frame_size(), "must be exactly one frame");
        if self.echo.is_some() {
            self.dispatch(Io::PlayPcm16(frame));
        }
    }

    /// Forget the audio seen while priming before the first frame is
    /// processed. Returns whether there was any.
    #[inline(always)]
    pub(crate) fn end_priming(&mut self) -> bool {
        let primed = std::mem::take(&mut self.priming);
        if primed {
            self.forget_audio();
            if let Some(echo) = &mut self.echo {
                echo.canceller.forget_audio();
                echo.through = Through::ALL;
            }
            self.voice.settle();
        }
        primed
    }

    /// Forget the audio that is still to come out, but not what was learned
    /// about the stream.
    fn forget_audio(&mut self) {
        self.stft.reset();
        if let Suppressor::Neural(net) = &mut self.suppressor {
            net.forget_audio();
        }
    }

    /// Process one frame. Both slices must hold exactly
    /// [`frame_size`](Self::frame_size) samples in the range -1 to 1.
    ///
    /// # Panics
    /// If either slice has the wrong length.
    #[inline]
    pub fn process_frame(&mut self, input: &[f32], output: &mut [f32]) -> FrameInfo {
        let hop = self.frame_size();
        assert_eq!(input.len(), hop, "input must be exactly one frame");
        assert_eq!(output.len(), hop, "output must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::Separate(input, output))
    }

    /// Process one frame in place.
    ///
    /// # Panics
    /// If the slice is not exactly one frame long.
    #[inline]
    pub fn process_frame_in_place(&mut self, frame: &mut [f32]) -> FrameInfo {
        assert_eq!(frame.len(), self.frame_size(), "must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::InPlace(frame))
    }

    /// Process one frame of 16-bit PCM.
    ///
    /// # Panics
    /// If either slice has the wrong length.
    #[inline]
    pub fn process_frame_i16(&mut self, input: &[i16], output: &mut [i16]) -> FrameInfo {
        let hop = self.frame_size();
        assert_eq!(input.len(), hop, "input must be exactly one frame");
        assert_eq!(output.len(), hop, "output must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::Pcm16(input, output))
    }

    /// Process one frame of 16-bit PCM in place.
    ///
    /// # Panics
    /// If the slice is not exactly one frame long.
    #[inline]
    pub fn process_frame_i16_in_place(&mut self, frame: &mut [i16]) -> FrameInfo {
        assert_eq!(frame.len(), self.frame_size(), "must be exactly one frame");
        self.end_priming();
        self.dispatch(Io::Pcm16InPlace(frame))
    }

    /// Run one frame with scratch memory of the size its sample rate calls
    /// for.
    #[inline]
    fn dispatch(&mut self, io: Io<'_>) -> FrameInfo {
        let plan = self.stft.plan();
        let need = scratch_len(plan.hop(), plan.transform_size());
        if need <= STACK_SMALL {
            self.on_stack::<STACK_SMALL>(io)
        } else if need <= STACK_MEDIUM {
            self.on_stack::<STACK_MEDIUM>(io)
        } else if need <= STACK_LARGE {
            self.on_stack::<STACK_LARGE>(io)
        } else {
            let mut scratch = std::mem::take(&mut self.scratch);
            let info = self.frame(io, &mut scratch);
            self.scratch = scratch;
            info
        }
    }

    /// Not inlined, so that a call takes no more stack than its own size
    /// needs.
    #[inline(never)]
    fn on_stack<const LEN: usize>(&mut self, io: Io<'_>) -> FrameInfo {
        let mut scratch = OnStack([0.0f32; LEN]);
        self.frame(io, &mut scratch.0)
    }

    #[inline(always)]
    fn frame(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        match self.kernel {
            Kernel::Portable => self.frame_portable(io, scratch),
            #[cfg(target_arch = "x86_64")]
            // SAFETY: this variant is only selected after the CPU reported
            // AVX2 support.
            Kernel::Avx2 => unsafe { self.frame_avx2(io, scratch) },
        }
    }

    #[inline(never)]
    fn frame_portable(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        self.run(io, scratch)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn frame_avx2(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        self.run(io, scratch)
    }

    /// The whole per-frame pipeline. It is force-inlined into each variant
    /// above so that the compiler vectorises it for that instruction set,
    /// and written so that each stage appears in it once.
    #[inline(always)]
    fn run(&mut self, io: Io<'_>, scratch: &mut [f32]) -> FrameInfo {
        let plan = self.stft.plan();
        let (hop, bins) = (plan.hop(), plan.bins());
        let transform_len = aligned(plan.scratch_len());
        let (re, scratch) = scratch.split_at_mut(aligned(bins));
        let (im, scratch) = scratch.split_at_mut(aligned(bins));
        let (power, scratch) = scratch.split_at_mut(aligned(bins));
        let (gain, scratch) = scratch.split_at_mut(aligned(bins));
        let (pcm, scratch) = scratch.split_at_mut(aligned(hop));
        let (transform, suppressor) = scratch.split_at_mut(transform_len);
        let (re, im) = (&mut re[..bins], &mut im[..bins]);
        let (power, gain) = (&mut power[..bins], &mut gain[..bins]);
        let pcm = &mut pcm[..hop];

        let input: &[f32] = match &io {
            Io::Separate(input, _) | Io::Observe(input) | Io::Play(input) => input,
            Io::InPlace(frame) => frame,
            Io::Pcm16(input, _) | Io::PlayPcm16(input) => {
                pcm::i16_to_f32(input, pcm);
                pcm
            }
            Io::Pcm16InPlace(frame) => {
                pcm::i16_to_f32(frame, pcm);
                pcm
            }
        };
        // Whether there may be an echo in this frame, and whether the suppressor
        // is told so. In headphones it would take the voice for one now and
        // then.
        let (mut heard, mut told) = (false, false);
        let mut echo_ahead = 0;
        let input = match &mut self.echo {
            None => input,
            Some(echo) => {
                if matches!(io, Io::Play(_) | Io::PlayPcm16(_)) {
                    let task = Task::Listen(input);
                    echo.canceller.process(task, re, im, transform);
                    return FrameInfo::default();
                }
                let task = Task::Cancel {
                    heard: input,
                    out: &mut gain[..hop],
                    hints: &mut echo.hints,
                };
                heard = echo.canceller.process(task, re, im, transform);
                told = heard && echo.canceller.finds_echo();
                echo_ahead = echo.canceller.ahead();
                &gain[..hop]
            }
        };
        self.stft.analyze(input, re, im, transform);
        for k in 0..bins {
            power[k] = re[k] * re[k] + im[k] * im[k];
        }
        // Digital silence teaches nothing and is passed through.
        let silent = sum(power) <= SILENCE_POWER * bins as f32;
        let observing = matches!(io, Io::Observe(_));

        // What is left of the echo. The network finds that out by itself.
        let left = &mut transform[..bins];
        if let (true, Some(echo)) = (told && self.estimate_echo, &mut self.echo) {
            let noise = match &self.suppressor {
                Suppressor::Neural(_) => &[],
                Suppressor::Statistical(stat) => stat.noise(),
            };
            echo.residual.estimate(power, noise, &echo.hints, left);
        }

        let speech_probability = match &mut self.suppressor {
            Suppressor::Neural(net) => match &mut self.echo {
                None => net.process(re, im, silent, None, &Through::ALL),
                Some(echo) => {
                    let hints = told.then_some(&echo.hints);
                    let speech = net.process(re, im, silent, hints, &echo.through);
                    // That was for the frame before; this one is next.
                    if told && self.estimate_echo {
                        echo.through.beside(power, left);
                    } else {
                        echo.through = Through::ALL;
                    }
                    speech
                }
            },
            Suppressor::Statistical(stat) => {
                if !silent {
                    stat.observe(power);
                }
                if silent || observing {
                    gain.fill(1.0);
                    0.0
                } else {
                    let speech = if told {
                        stat.gains::<true>(power, left, gain, suppressor)
                    } else {
                        stat.gains::<false>(power, &[], gain, suppressor)
                    };
                    for k in 0..bins {
                        re[k] *= gain[k];
                        im[k] *= gain[k];
                    }
                    speech
                }
            }
        };
        let active = self.voice.active();
        if active {
            // Is this the voice of this side, or could it be what is left of
            // an echo? Only the network can tell.
            let own = match (heard, &self.echo) {
                (true, Some(echo)) => {
                    let mine = sum_by(re, im, |re, im| re * re + im * im);
                    mine > REST * sum(&echo.hints.echo)
                }
                _ => true,
            };
            let speech = match &self.suppressor {
                Suppressor::Statistical(_) if !own => 0.0,
                _ => speech_probability,
            };
            let heard = self.voice.measure(power, re, im, speech, own);
            if self.linked {
                self.heard = heard;
            } else {
                self.voice.follow(&heard);
            }
        }
        let (output, pcm_output): (&mut [f32], Option<&mut [i16]>) = match io {
            Io::Separate(_, output) => (output, None),
            Io::InPlace(frame) => (frame, None),
            Io::Pcm16(_, output) | Io::Pcm16InPlace(output) => (pcm, Some(output)),
            Io::Observe(_) | Io::Play(_) | Io::PlayPcm16(_) => return FrameInfo::default(),
        };
        if self.config.high_pass {
            for (k, &h) in HIGH_PASS.iter().enumerate() {
                re[k] *= h;
                im[k] *= h;
            }
        }

        if active {
            self.voice.shape(re, im);
        }
        self.stft.synthesize(re, im, output, transform);
        if self.voice.limits() && !self.linked {
            let mut peaks = Peaks::default();
            voice::look(output, self.stft.overlap(), &mut peaks);
            if let Some(course) = self.voice.course(&peaks) {
                course.apply(output);
            }
        }
        if let Some(pcm_output) = pcm_output {
            pcm::f32_to_i16(output, pcm_output);
        }
        FrameInfo {
            speech_probability,
            echo_ahead,
        }
    }
}

enum Io<'a> {
    Separate(&'a [f32], &'a mut [f32]),
    InPlace(&'a mut [f32]),
    Pcm16(&'a [i16], &'a mut [i16]),
    Pcm16InPlace(&'a mut [i16]),
    /// Analysis only, to learn the noise floor.
    Observe(&'a [f32]),
    /// What the loudspeaker plays during the next frame.
    Play(&'a [f32]),
    PlayPcm16(&'a [i16]),
}
