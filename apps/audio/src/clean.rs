//! The cleaning itself.

use crate::state::Model;
use quell::{Config, Denoiser, Error, FrameInfo, LearnedVoice};

/// The engine set up for the sound of one microphone.
pub struct Cleaner {
    denoiser: Denoiser,
    model: Model,
    limit_db: f32,
    voice: bool,
    only_mine: bool,
}

impl Cleaner {
    /// With `echo` it removes what comes from the loudspeakers, whose sound it needs for that.
    pub fn new(rate: u32, model: Model, limit_db: f32, echo: bool) -> Result<Self, Error> {
        let config = config(rate, model, limit_db, false).echo_cancellation(echo);
        let mut denoiser = Denoiser::new(config)?;
        // What is above full scale would be cut off by the device.
        denoiser.set_ceiling(true);
        Ok(Self {
            denoiser,
            model,
            limit_db,
            voice: false,
            only_mine: false,
        })
    }

    /// Samples by which the clean sound is behind.
    pub fn latency(&self) -> usize {
        self.denoiser.latency_samples()
    }

    pub fn set_limit(&mut self, limit_db: f32) {
        if limit_db != self.limit_db && limit_db.is_finite() {
            self.limit_db = limit_db;
            // Fails only for limits that `suited` does not let through.
            let _ = self
                .denoiser
                .set_attenuation_limit_db(suited(self.model, limit_db));
        }
    }

    /// Whether the voice is to sound better than the microphone lets it. This comes and goes within
    /// a tenth of a second.
    pub fn set_voice(&mut self, on: bool) {
        if on != self.voice {
            self.voice = on;
            self.denoiser.set_voice_enhancement(on);
        }
    }

    /// Whether others in the room are held back while the person pauses, as far as they are much
    /// softer.
    pub fn set_only_mine(&mut self, on: bool) {
        if on != self.only_mine {
            self.only_mine = on;
            self.denoiser.set_only_near(on);
        }
    }

    /// What is known by now about the voice and the microphone.
    pub fn learned(&self) -> LearnedVoice {
        self.denoiser.voice()
    }

    /// Go on with what another cleaner has learned.
    pub fn recall(&mut self, learned: &LearnedVoice) {
        self.denoiser.set_voice(learned);
    }

    /// Whether the microphone hears the loudspeakers, as far as that is known by now. Nobody can
    /// tell if no echo is to be removed.
    pub fn finds_echo(&self) -> Option<bool> {
        let looks = self.denoiser.config().echo_cancellation;
        looks.then(|| self.denoiser.finds_echo())
    }

    /// Begin with what is known about that already.
    pub fn expect_echo(&mut self, there: bool) {
        self.denoiser.expect_echo(there);
    }

    /// Clean a frame of 10 ms, and tell what has been learned about it.
    ///
    /// `speaker` is what the loudspeakers play, on the clock of the microphone and always the same
    /// time later or earlier than that, or silence if nobody knows it.
    pub fn process_pair(
        &mut self,
        microphone: &[f32],
        speaker: &[f32],
        clean: &mut [f32],
    ) -> FrameInfo {
        self.denoiser.play(speaker);
        self.denoiser.process_frame(microphone, clean)
    }
}

/// The settings of the engine for what the person has chosen.
pub fn config(rate: u32, model: Model, limit_db: f32, voice: bool) -> Config {
    Config::new(rate)
        .model(model.into())
        .voice_enhancement(voice)
        .attenuation_limit_db(suited(model, limit_db))
}

/// The limit that the engine gets. As much as possible is for each model as much as it can do
/// without making mistakes that are heard.
fn suited(model: Model, limit_db: f32) -> f32 {
    limit_db.clamp(
        0.0,
        quell::Model::from(model).default_attenuation_limit_db(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use quell::synth::{rms, speech_like, white_noise, Rng};

    /// A microphone that is turned up too far cuts the voice off. What is left of it without the
    /// noise reaches further than that, and the device would cut it off once more.
    #[test]
    fn nothing_leaves_above_full_scale() {
        const RATE: usize = 48_000;
        let mut rng = Rng::new(5);
        let voice = speech_like(&mut rng, RATE as u32, 6 * RATE);
        let gain = 0.5 / rms(&voice);
        let noise = white_noise(&mut rng, voice.len(), 0.1);
        let heard: Vec<f32> = voice
            .iter()
            .zip(&noise)
            .map(|(v, n)| (gain * v + n).clamp(-1.0, 1.0))
            .collect();
        let mut plain = Denoiser::new(config(RATE as u32, Model::Neural, 60.0, false)).unwrap();
        let mut cleaner = Cleaner::new(RATE as u32, Model::Neural, 60.0, false).unwrap();
        let (mut without, mut most) = (0.0f32, 0.0f32);
        let mut clean = [0.0; RATE / 100];
        for frame in heard.as_chunks::<{ RATE / 100 }>().0 {
            plain.process_frame(frame, &mut clean);
            without = clean.iter().fold(without, |m, x| m.max(x.abs()));
            cleaner.process_pair(frame, &[0.0; RATE / 100], &mut clean);
            most = clean.iter().fold(most, |m, x| m.max(x.abs()));
        }
        assert!(without > 1.02 && most <= 1.0, "{without}, {most}");
    }
}
