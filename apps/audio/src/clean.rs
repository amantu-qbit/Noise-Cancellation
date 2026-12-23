//! The cleaning itself.

use crate::state::Model;
use quell::{Config, Denoiser, Error, FrameInfo};

/// The engine set up for the sound of one microphone.
pub struct Cleaner {
    denoiser: Denoiser,
    model: Model,
    limit_db: f32,
}

impl Cleaner {
    /// With `echo` it removes what comes from the loudspeakers, whose sound it needs for that.
    pub fn new(rate: u32, model: Model, limit_db: f32, echo: bool) -> Result<Self, Error> {
        let config = config(rate, model, limit_db).echo_cancellation(echo);
        Ok(Self {
            denoiser: Denoiser::new(config)?,
            model,
            limit_db,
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
pub fn config(rate: u32, model: Model, limit_db: f32) -> Config {
    Config::new(rate)
        .model(model.into())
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
