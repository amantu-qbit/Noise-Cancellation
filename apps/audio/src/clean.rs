//! The cleaning itself.

use crate::state::Model;
use quell::{Config, Denoiser, Error};

/// The engine set up for the sound of one microphone.
pub struct Cleaner {
    denoiser: Denoiser,
    model: Model,
    limit_db: f32,
}

impl Cleaner {
    pub fn new(rate: u32, model: Model, limit_db: f32) -> Result<Self, Error> {
        let denoiser = Denoiser::new(config(rate, model, limit_db))?;
        Ok(Self {
            denoiser,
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

    /// Clean a frame of 10 ms and return how likely it is that somebody speaks in it.
    ///
    /// `speaker` is what the loudspeakers were given to play, on the clock of the microphone: the
    /// same place in both frames is the same moment, give or take a constant that
    /// [`Speakers`](crate::work::Speakers) holds steady. It is silence if nobody knows. The engine
    /// has no use for it yet; this is the place where it will remove the echo.
    pub fn process_pair(&mut self, microphone: &[f32], speaker: &[f32], clean: &mut [f32]) -> f32 {
        debug_assert_eq!(microphone.len(), speaker.len());
        self.denoiser
            .process_frame(microphone, clean)
            .speech_probability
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
