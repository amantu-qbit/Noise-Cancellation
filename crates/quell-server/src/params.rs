//! Request parameters, taken from the query string.

use quell::{Alignment, MultiChannelDenoiser};

use crate::error::ApiError;
use crate::ServerConfig;

pub use quell::pcm::SampleFormat;

/// Decoded query string: keys with their values, in order.
#[derive(Debug, Default)]
pub struct Query {
    pairs: Vec<(String, String, bool)>,
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len()
                && hex(bytes[i + 1]).is_some()
                && hex(bytes[i + 2]).is_some() =>
            {
                out.push((hex(bytes[i + 1]).unwrap() * 16 + hex(bytes[i + 2]).unwrap()) as u8);
                i += 2;
            }
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Query {
    /// Split and decode a raw query string.
    pub fn parse(raw: Option<&str>) -> Self {
        let pairs = raw
            .unwrap_or("")
            .split('&')
            .filter(|part| !part.is_empty())
            .map(|part| {
                let (key, value) = part.split_once('=').unwrap_or((part, ""));
                (percent_decode(key), percent_decode(value), false)
            })
            .collect();
        Self { pairs }
    }

    /// Take the value of the first of `names` that is present.
    pub fn take(&mut self, names: &[&str]) -> Option<String> {
        let mut found = None;
        for (key, value, used) in &mut self.pairs {
            if names.contains(&key.as_str()) {
                *used = true;
                if found.is_none() {
                    found = Some(value.clone());
                }
            }
        }
        found
    }

    fn number<T: std::str::FromStr>(&mut self, names: &[&str]) -> Result<Option<T>, ApiError> {
        match self.take(names) {
            None => Ok(None),
            Some(value) => value.trim().parse().map(Some).map_err(|_| {
                ApiError::bad_request(
                    "bad_parameter",
                    format!("'{}' is not a valid value for {}", value, names[0]),
                )
            }),
        }
    }

    fn flag(&mut self, names: &[&str]) -> Result<Option<bool>, ApiError> {
        match self.take(names) {
            None => Ok(None),
            Some(value) => match value.to_ascii_lowercase().as_str() {
                "" | "1" | "true" | "yes" | "on" => Ok(Some(true)),
                "0" | "false" | "no" | "off" => Ok(Some(false)),
                _ => Err(ApiError::bad_request(
                    "bad_parameter",
                    format!(
                        "'{}' is not a valid value for {}: use true or false",
                        value, names[0]
                    ),
                )),
            },
        }
    }

    /// Fail if a parameter was given that nothing asked for, so that a
    /// misspelt name is reported instead of silently ignored.
    pub fn finish(self) -> Result<(), ApiError> {
        match self.pairs.iter().find(|(_, _, used)| !used) {
            None => Ok(()),
            Some((key, _, _)) => Err(ApiError::bad_request(
                "unknown_parameter",
                format!("unknown parameter '{key}'"),
            )),
        }
    }
}

/// Settings of the suppressor that a request may choose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EngineParams {
    /// How speech is told from noise.
    pub model: quell::Model,
    /// Largest attenuation applied to noise, in dB.
    pub attenuation_db: f32,
    /// Cut rumble below 50 Hz and most of a constant offset.
    pub high_pass: bool,
    /// The last channel is what a loudspeaker plays: take its echo out of
    /// the others, which are all that comes back.
    pub echo: bool,
    /// Make the voice sound better, in all channels alike.
    pub voice: bool,
    /// Let only the voice at the microphone through.
    pub only_near: bool,
}

impl EngineParams {
    fn take(query: &mut Query, limits: &ServerConfig) -> Result<Self, ApiError> {
        let model = match query.take(&["model"]) {
            None => limits.model,
            Some(name) => name.parse().map_err(|_| {
                ApiError::bad_request(
                    "bad_parameter",
                    format!("'{name}' is not a valid value for model: use neural or statistical"),
                )
            })?,
        };
        let attenuation_db = query
            .number::<f32>(&["attenuation_db", "attenuation"])?
            .unwrap_or(model.default_attenuation_limit_db());
        check_attenuation(attenuation_db)?;
        let high_pass = query.flag(&["high_pass"])?.unwrap_or(true);
        let echo = query.flag(&["echo"])?.unwrap_or(false);
        let voice = query.flag(&["voice"])?.unwrap_or(false);
        let only_near = query.flag(&["only_near"])?.unwrap_or(false);
        Ok(Self {
            model,
            attenuation_db,
            high_pass,
            echo,
            voice,
            only_near,
        })
    }

    /// Check that audio with so many channels is what these settings need.
    pub fn check_channels(&self, channels: usize) -> Result<(), ApiError> {
        if self.echo && channels < 2 {
            return Err(ApiError::bad_request(
                "bad_channels",
                "echo needs at least two channels: a microphone, and last what the loudspeaker \
                 plays",
            ));
        }
        Ok(())
    }

    /// The suppressor for interleaved audio of so many channels.
    pub fn denoiser(
        &self,
        sample_rate: u32,
        channels: usize,
        alignment: Alignment,
    ) -> Result<MultiChannelDenoiser, quell::Error> {
        let config = quell::Config::new(sample_rate)
            .model(self.model)
            .attenuation_limit_db(self.attenuation_db)
            .high_pass(self.high_pass)
            .voice_enhancement(self.voice)
            .only_near(self.only_near);
        if self.echo {
            MultiChannelDenoiser::with_loudspeaker(config, channels, alignment)
        } else {
            MultiChannelDenoiser::new(config, channels, alignment)
        }
    }
}

/// Check an attenuation limit given by a client.
pub fn check_attenuation(db: f32) -> Result<(), ApiError> {
    if db.is_finite() && (0.0..=100.0).contains(&db) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "bad_parameter",
            "attenuation_db must be between 0 and 100",
        ))
    }
}

/// Layout of raw PCM audio.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PcmLayout {
    /// Samples per second.
    pub sample_rate: u32,
    /// Interleaved channels.
    pub channels: usize,
    /// Sample encoding.
    pub format: SampleFormat,
}

impl PcmLayout {
    /// Bytes of one sample frame (one sample for every channel).
    pub fn block(&self) -> usize {
        self.format.bytes() * self.channels
    }
}

/// Cuts a stream of raw PCM bytes into whole sample frames, whatever the
/// sizes of the pieces it arrives in.
#[derive(Debug)]
pub struct Deframer {
    layout: PcmLayout,
    /// The front of a sample frame whose rest has not arrived yet.
    partial: Vec<u8>,
}

impl Deframer {
    /// Start at a sample-frame boundary.
    pub fn new(layout: PcmLayout) -> Self {
        Self {
            layout,
            partial: Vec::new(),
        }
    }

    /// Decode the whole sample frames now available and append them,
    /// interleaved, to `out`.
    pub fn push(&mut self, mut bytes: &[u8], out: &mut Vec<f32>) {
        let block = self.layout.block();
        if !self.partial.is_empty() {
            let take = (block - self.partial.len()).min(bytes.len());
            self.partial.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.partial.len() < block {
                return;
            }
            self.layout.format.decode(&self.partial, out);
            self.partial.clear();
        }
        let whole = bytes.len() - bytes.len() % block;
        self.layout.format.decode(&bytes[..whole], out);
        self.partial.extend_from_slice(&bytes[whole..]);
    }

    /// Forget a partly received sample frame.
    pub fn reset(&mut self) {
        self.partial.clear();
    }
}

/// Check a sample rate and channel count against what the engine and this
/// server accept.
pub fn check_layout(
    sample_rate: u32,
    channels: usize,
    limits: &ServerConfig,
) -> Result<(), ApiError> {
    if !quell::is_supported_sample_rate(sample_rate) {
        return Err(ApiError::bad_request(
            "unsupported_sample_rate",
            format!(
                "sample rate {sample_rate} Hz is not supported: use a multiple of 100 Hz from \
                 8000 to 192000, such as 16000 or 48000"
            ),
        ));
    }
    if channels == 0 || channels > limits.max_channels {
        return Err(ApiError::bad_request(
            "bad_channels",
            format!("channels must be between 1 and {}", limits.max_channels),
        ));
    }
    Ok(())
}

fn take_layout(query: &mut Query, limits: &ServerConfig) -> Result<Option<PcmLayout>, ApiError> {
    let sample_rate = query.number::<u32>(&["sample_rate", "rate"])?;
    let channels = query.number::<usize>(&["channels"])?;
    let format = query
        .take(&["format"])
        .map(|v| {
            v.parse::<SampleFormat>().map_err(|_| {
                ApiError::bad_request(
                    "bad_format",
                    format!("unknown sample format '{v}': use s16le, f32le, mulaw or alaw"),
                )
            })
        })
        .transpose()?;
    let Some(sample_rate) = sample_rate else {
        if channels.is_some() || format.is_some() {
            return Err(ApiError::bad_request(
                "missing_parameter",
                "sample_rate is required when channels or format is given",
            ));
        }
        return Ok(None);
    };
    let channels = channels.unwrap_or(1);
    check_layout(sample_rate, channels, limits)?;
    Ok(Some(PcmLayout {
        sample_rate,
        channels,
        format: format.unwrap_or_default(),
    }))
}

/// Parameters of a WebSocket stream.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamParams {
    /// Layout of the audio in both directions.
    pub layout: PcmLayout,
    /// Suppressor settings.
    pub engine: EngineParams,
    /// Send a speech-probability event every this many frames of 10 ms;
    /// zero for none.
    pub vad_frames: u32,
}

impl StreamParams {
    /// Read the parameters of `GET /v1/stream`.
    pub fn parse(raw: Option<&str>, limits: &ServerConfig) -> Result<Self, ApiError> {
        let mut query = Query::parse(raw);
        query.take(&["api_key"]);
        let layout = take_layout(&mut query, limits)?.ok_or_else(|| {
            ApiError::bad_request(
                "missing_parameter",
                "sample_rate is required, for example /v1/stream?sample_rate=16000",
            )
        })?;
        let engine = EngineParams::take(&mut query, limits)?;
        engine.check_channels(layout.channels)?;
        let vad_ms = query.number::<u32>(&["vad"])?.unwrap_or(0);
        if vad_ms != 0 && !(10..=60_000).contains(&vad_ms) {
            return Err(ApiError::bad_request(
                "bad_parameter",
                "vad is an interval in milliseconds between 10 and 60000, or 0 for none",
            ));
        }
        query.finish()?;
        Ok(Self {
            layout,
            engine,
            vad_frames: vad_ms.div_ceil(10),
        })
    }

    /// How many of the `most` streams at once this one counts for: one for
    /// each channel that comes back, two if an echo is taken out of it, which
    /// costs about as much again.
    pub fn slots(&self, most: usize) -> u32 {
        let slots = if self.engine.echo {
            2 * self.layout.channels.saturating_sub(1)
        } else {
            self.layout.channels
        };
        // An idle server takes any stream.
        slots.min(most).max(1) as u32
    }
}

/// Seconds of the opening of an upload that the noise is learned from before
/// it is cleaned, unless the request says otherwise.
pub const DEFAULT_PRIME_SECONDS: f32 = 3.0;
/// The most a request may ask for; the opening is held in memory.
pub const MAX_PRIME_SECONDS: f32 = 10.0;

/// Parameters of a batch request.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BatchParams {
    /// Layout of the body when it is raw PCM; `None` when it is a WAV file.
    pub raw: Option<PcmLayout>,
    /// Suppressor settings.
    pub engine: EngineParams,
    /// Seconds of the opening to learn the noise from first; zero for none.
    pub prime_seconds: f32,
}

impl BatchParams {
    /// Read the parameters of `POST /v1/denoise`.
    pub fn parse(raw: Option<&str>, limits: &ServerConfig) -> Result<Self, ApiError> {
        let mut query = Query::parse(raw);
        query.take(&["api_key"]);
        let layout = take_layout(&mut query, limits)?;
        let engine = EngineParams::take(&mut query, limits)?;
        if let Some(layout) = layout {
            engine.check_channels(layout.channels)?;
        }
        let prime_seconds = query
            .number::<f32>(&["prime"])?
            .unwrap_or(DEFAULT_PRIME_SECONDS);
        if !(0.0..=MAX_PRIME_SECONDS).contains(&prime_seconds) {
            return Err(ApiError::bad_request(
                "bad_parameter",
                format!("prime must be between 0 and {MAX_PRIME_SECONDS} seconds"),
            ));
        }
        query.finish()?;
        Ok(Self {
            raw: layout,
            engine,
            prime_seconds,
        })
    }

    /// Samples of the opening to learn from for audio with this layout: a
    /// whole number of frames for every channel.
    pub fn prime_samples(&self, sample_rate: u32, channels: usize) -> usize {
        let frame = (sample_rate / 100) as usize;
        let frames = (self.prime_seconds as f64 * 100.0) as usize;
        frames * frame * channels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> ServerConfig {
        ServerConfig::default()
    }

    #[test]
    fn stream_parameters_have_sensible_defaults() {
        let p = StreamParams::parse(Some("sample_rate=16000"), &limits()).unwrap();
        assert_eq!(p.layout.sample_rate, 16000);
        assert_eq!(p.layout.channels, 1);
        assert_eq!(p.layout.format, SampleFormat::S16le);
        assert_eq!(p.layout.block(), 2);
        assert_eq!(p.engine.attenuation_db, 60.0);
        assert!(p.engine.high_pass);
        assert!(!p.engine.echo);
        assert!(!p.engine.voice);
        assert!(!p.engine.only_near);
        assert_eq!(p.vad_frames, 0);

        let query = "sample_rate=16000&model=statistical";
        let p = StreamParams::parse(Some(query), &limits()).unwrap();
        assert_eq!(p.engine.attenuation_db, 24.0);
    }

    #[test]
    fn stream_parameters_are_read_and_checked() {
        let p = StreamParams::parse(
            Some("rate=48000&channels=2&format=f32le&attenuation_db=12.5&high_pass=false&vad=95&api_key=x%20y"),
            &limits(),
        )
        .unwrap();
        assert_eq!(p.layout.sample_rate, 48000);
        assert_eq!(p.layout.channels, 2);
        assert_eq!(p.layout.format, SampleFormat::F32le);
        assert_eq!(p.layout.block(), 8);
        assert_eq!(p.engine.attenuation_db, 12.5);
        assert!(!p.engine.high_pass);
        assert_eq!(p.vad_frames, 10);

        let query = "sample_rate=16000&channels=2&echo=true";
        let p = StreamParams::parse(Some(query), &limits()).unwrap();
        assert!(p.engine.echo);
        let p = StreamParams::parse(Some("sample_rate=16000&voice=true"), &limits()).unwrap();
        assert!(p.engine.voice);
        let p = StreamParams::parse(Some("sample_rate=16000&only_near=1"), &limits()).unwrap();
        assert!(p.engine.only_near);

        let code = |q: &str| StreamParams::parse(Some(q), &limits()).unwrap_err().code;
        assert_eq!(code("sample_rate=16000&echo=true"), "bad_channels");
        assert_eq!(code("sample_rate=16000&echo=loud"), "bad_parameter");
        assert_eq!(code("sample_rate=16000&voice=deep"), "bad_parameter");
        assert_eq!(code(""), "missing_parameter");
        assert_eq!(code("channels=2"), "missing_parameter");
        assert_eq!(code("sample_rate=22050"), "unsupported_sample_rate");
        assert_eq!(code("sample_rate=abc"), "bad_parameter");
        assert_eq!(code("sample_rate=16000&channels=0"), "bad_channels");
        assert_eq!(code("sample_rate=16000&channels=99"), "bad_channels");
        assert_eq!(code("sample_rate=16000&format=mp3"), "bad_format");
        assert_eq!(code("sample_rate=16000&attenuation_db=-3"), "bad_parameter");
        assert_eq!(
            code("sample_rate=16000&attenuation_db=nan"),
            "bad_parameter"
        );
        assert_eq!(code("sample_rate=16000&high_pass=maybe"), "bad_parameter");
        let slots = |query: &str, most| {
            let params = StreamParams::parse(Some(query), &limits()).unwrap();
            params.slots(most)
        };
        assert_eq!(slots("sample_rate=16000", 100), 1);
        assert_eq!(slots("sample_rate=16000&channels=2", 100), 2);
        assert_eq!(slots("sample_rate=16000&channels=2&echo=true", 100), 2);
        assert_eq!(slots("sample_rate=16000&channels=4&echo=true", 100), 6);
        assert_eq!(slots("sample_rate=16000&channels=4&echo=true", 4), 4);
        assert_eq!(slots("sample_rate=16000", 0), 1);
        assert_eq!(code("sample_rate=16000&vad=5"), "bad_parameter");
        assert_eq!(
            code("sample_rate=16000&sampleRate=8000"),
            "unknown_parameter"
        );
    }

    #[test]
    fn batch_parameters_distinguish_wav_from_raw() {
        let p = BatchParams::parse(None, &limits()).unwrap();
        assert_eq!(p.raw, None);
        assert_eq!(p.prime_seconds, DEFAULT_PRIME_SECONDS);
        assert_eq!(p.prime_samples(44_100, 2), 300 * 441 * 2);
        let p = BatchParams::parse(Some("prime=0.257"), &limits()).unwrap();
        assert_eq!(p.prime_samples(8000, 1), 25 * 80);
        assert_eq!(
            BatchParams::parse(Some("prime=0"), &limits())
                .unwrap()
                .prime_samples(8000, 1),
            0
        );
        for bad in ["prime=-1", "prime=11", "prime=nan", "prime=soon"] {
            assert_eq!(
                BatchParams::parse(Some(bad), &limits()).unwrap_err().code,
                "bad_parameter",
                "{bad}"
            );
        }
        let p = BatchParams::parse(Some("attenuation=30"), &limits()).unwrap();
        assert_eq!(p.raw, None);
        assert_eq!(p.engine.attenuation_db, 30.0);
        let p = BatchParams::parse(Some("sample_rate=8000&format=s16le"), &limits()).unwrap();
        assert_eq!(p.raw.unwrap().sample_rate, 8000);
        // How many channels a WAV file has is not known yet.
        assert!(BatchParams::parse(Some("echo=1&voice=1"), &limits()).is_ok());
        assert_eq!(
            BatchParams::parse(Some("sample_rate=8000&echo=1"), &limits())
                .unwrap_err()
                .code,
            "bad_channels"
        );
        assert_eq!(
            BatchParams::parse(Some("format=s16le"), &limits())
                .unwrap_err()
                .code,
            "missing_parameter"
        );
    }

    #[test]
    fn deframer_keeps_sample_frames_whole() {
        let layout = PcmLayout {
            sample_rate: 16000,
            channels: 2,
            format: SampleFormat::S16le,
        };
        let samples: Vec<f32> = (0..64).map(|i| (i as f32 - 32.0) / 64.0).collect();
        let mut bytes = Vec::new();
        layout.format.encode(&samples, &mut bytes);
        for piece in [1usize, 2, 3, 4, 5, 7, 13, 128] {
            let mut deframer = Deframer::new(layout);
            let mut out = Vec::new();
            for chunk in bytes.chunks(piece) {
                deframer.push(chunk, &mut out);
                assert_eq!(out.len() % 2, 0);
            }
            assert_eq!(out, samples, "pieces of {piece}");
        }
        // A dangling half frame is dropped on reset.
        let mut deframer = Deframer::new(layout);
        let mut out = Vec::new();
        deframer.push(&bytes[..3], &mut out);
        deframer.reset();
        deframer.push(&bytes[..4], &mut out);
        assert_eq!(out, &samples[..2]);
    }

    #[test]
    fn query_decoding_handles_escapes() {
        let mut q = Query::parse(Some("a=1%2B1&b=x+y&c&d=%zz&e=%41"));
        assert_eq!(q.take(&["a"]).as_deref(), Some("1+1"));
        assert_eq!(q.take(&["b"]).as_deref(), Some("x y"));
        assert_eq!(q.take(&["c"]).as_deref(), Some(""));
        assert_eq!(q.take(&["d"]).as_deref(), Some("%zz"));
        assert_eq!(q.take(&["e"]).as_deref(), Some("A"));
        assert_eq!(q.take(&["missing"]), None);
        q.finish().unwrap();
    }
}
