//! Another rate for sound with several channels.

use crate::resample::{Resampler, THOROUGH};

/// The most channels that are converted, times the ratio of the rates: 64 channels between 48 kHz
/// and 192 kHz. The memory for a filter grows with both, and a damaged file may claim anything.
const MOST: f64 = 256.0;

/// Whether sound can be converted without asking for memory out of proportion.
pub fn is_possible(from: u32, to: u32, channels: usize) -> bool {
    let ratio = from as f64 / to as f64;
    channels as f64 * ratio.max(ratio.recip()) <= MOST
}

/// A converter for every channel.
pub struct Converter {
    channels: Vec<Resampler>,
    /// Samples of one of them.
    single: Vec<f32>,
}

impl Converter {
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        let new = |_| Resampler::new(from, to, THOROUGH);
        Self {
            channels: (0..channels).map(new).collect(),
            single: Vec::new(),
        }
    }

    /// Convert interleaved samples and append them to `out`. At the end, all is handed out that is
    /// held back.
    pub fn convert(&mut self, samples: &[f32], out: &mut Vec<f32>, end: bool) {
        let count = self.channels.len();
        let begin = out.len();
        for (channel, converter) in self.channels.iter_mut().enumerate() {
            self.single.clear();
            self.single
                .extend(samples.iter().skip(channel).step_by(count));
            let mut frame = 0;
            let mut put = |sample| {
                let place = begin + frame * count + channel;
                if out.len() <= place {
                    out.resize(begin + (frame + 1) * count, 0.0);
                }
                out[place] = sample;
                frame += 1;
            };
            converter.convert(&self.single, &mut put);
            if end {
                converter.finish(&mut put);
            }
        }
    }
}
