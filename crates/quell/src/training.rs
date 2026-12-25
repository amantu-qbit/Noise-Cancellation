//! What the training code needs of the engine: the network learns from what
//! the echo canceller leaves, so the two have to be the same.

use crate::denoiser::kernels;
use crate::echo::{EchoCanceller, Hints, Task, BINS};
use crate::stft::Plan;
use crate::Error;

/// The echo canceller without the suppressor behind it.
#[derive(Debug)]
pub struct Canceller {
    inner: EchoCanceller,
    hints: Hints,
    re: Vec<f32>,
    im: Vec<f32>,
    scratch: Vec<f32>,
}

impl Canceller {
    pub fn new(sample_rate: u32) -> Result<Self, Error> {
        let plan = Plan::get(sample_rate)?;
        Ok(Self {
            hints: Hints::NONE,
            re: vec![0.0; plan.bins()],
            im: vec![0.0; plan.bins()],
            scratch: vec![0.0; plan.scratch_len()],
            inner: EchoCanceller::new(plan, kernels().1),
        })
    }

    pub fn reset(&mut self) {
        self.inner.reset();
    }

    /// Take the echo of 10 ms of `played` out of `heard`. `echo` and
    /// `reference` receive the power of the predicted echo and of what it
    /// stems from in every bin up to 8 kHz, or zeros as long as there seems
    /// to be no echo: the engine does not tell the network about one then.
    pub fn process(
        &mut self,
        heard: &[f32],
        played: &[f32],
        out: &mut [f32],
        echo: &mut [f32; BINS],
        reference: &mut [f32; BINS],
    ) {
        self.hints = Hints::NONE;
        let hints = &mut self.hints;
        for task in [Task::Listen(played), Task::Cancel { heard, out, hints }] {
            self.inner
                .process(task, &mut self.re, &mut self.im, &mut self.scratch);
        }
        if !self.inner.finds_echo() {
            self.hints = Hints::NONE;
        }
        echo.copy_from_slice(&self.hints.echo[..BINS]);
        reference.copy_from_slice(&self.hints.played[..BINS]);
    }
}
