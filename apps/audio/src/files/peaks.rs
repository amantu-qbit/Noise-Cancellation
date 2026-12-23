//! The picture of a whole recording, however long it is.

use crate::state::PEAKS;

/// Spans that are kept. The more there are, the closer the picture comes to the truth.
const SPANS: usize = 8 * PEAKS;

/// The peaks of a recording whose length need not be known before its end.
pub struct Peaks {
    /// The highest level in each span of `frames` frames.
    spans: Vec<f32>,
    frames: u64,
    /// The highest level in the span that is not complete, and frames in it.
    peak: f32,
    count: u64,
}

impl Default for Peaks {
    fn default() -> Self {
        Self {
            spans: Vec::with_capacity(SPANS),
            frames: 1,
            peak: 0.0,
            count: 0,
        }
    }
}

impl Peaks {
    /// Take in interleaved samples.
    pub fn push(&mut self, samples: &[f32], channels: usize) {
        for frame in samples.chunks_exact(channels) {
            self.peak = frame
                .iter()
                .fold(self.peak, |most, sample| most.max(sample.abs()));
            self.count += 1;
            if self.count == self.frames {
                self.spans.push(self.peak);
                (self.peak, self.count) = (0.0, 0);
                if self.spans.len() == SPANS {
                    let pairs = self.spans.chunks(2).map(|pair| pair[0].max(pair[1]));
                    self.spans = pairs.collect();
                    self.spans.reserve_exact(SPANS - self.spans.len());
                    self.frames *= 2;
                }
            }
        }
    }

    /// Frames so far.
    pub fn length(&self) -> u64 {
        self.spans.len() as u64 * self.frames + self.count
    }

    /// The part that is there of the [`PEAKS`] peaks of a recording of `length` frames.
    pub fn draw(&self, length: u64) -> Vec<f32> {
        let length = length.max(self.length()).max(1);
        let there = PEAKS as u64 * self.length() / length;
        let last = self.spans.len().max(1) as u64 - 1;
        let peak = |i: u64| {
            let span = |i: u64| (i * length / PEAKS as u64 / self.frames).min(last);
            let spans = self.spans.get(span(i) as usize..=span(i + 1) as usize);
            let peak = spans.unwrap_or(&[]).iter().copied().fold(0.0, f32::max);
            (1000.0 * peak.min(1.0)).round() / 1000.0
        };
        (0..there).map(peak).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_shows_every_part_in_its_place() {
        for length in [1, 7, 400, 3199, 3200, 48_000, 1_000_000] {
            // Rises from 0 to 1 in even steps.
            let sound: Vec<f32> = (1..=length).map(|i| i as f32 / length as f32).collect();
            let mut peaks = Peaks::default();
            for piece in sound.chunks(777) {
                peaks.push(piece, 1);
            }
            assert_eq!(peaks.length(), length);
            let picture = peaks.draw(length);
            assert_eq!(picture.len(), PEAKS, "{length} frames");
            for (i, peak) in picture.iter().enumerate() {
                let expected = (i + 1) as f32 / PEAKS as f32;
                let room = 0.002 + 1.0 / length as f32;
                assert!((peak - expected).abs() <= room, "{length}: {i} is {peak}");
            }
        }
    }

    #[test]
    fn a_picture_grows_with_the_sound() {
        let mut peaks = Peaks::default();
        assert!(peaks.draw(1000).is_empty());
        peaks.push(&[0.25, -0.5].repeat(500), 2);
        assert_eq!(peaks.draw(1000), vec![0.5; PEAKS / 2]);
        // Longer than it was said to be.
        peaks.push(&[0.25, -0.5].repeat(1000), 2);
        assert_eq!(peaks.draw(1000), vec![0.5; PEAKS]);
    }
}
