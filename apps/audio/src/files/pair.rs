//! A file and its clean version, to be played side by side.

use super::decode::{Decoder, Map};
use super::formats::Failure;
use crate::player::{Frame, Tape};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Frames that are read at a time.
const PIECE: usize = 2048;

/// Where the two are.
#[derive(Clone)]
pub struct Sides {
    pub before: PathBuf,
    pub after: PathBuf,
    /// The way through the file, from when it was cleaned.
    pub map: Arc<Map>,
}

pub struct Pair {
    /// The file and its clean version.
    reels: [Reel; 2],
    rate: u32,
    length: u64,
    at: u64,
}

struct Reel {
    decoder: Decoder,
    piece: Vec<f32>,
    /// Samples of the piece that have been used.
    used: usize,
}

impl Pair {
    /// Open both at `position`, from 0 to 1.
    pub fn open(sides: &Sides, position: f64) -> Result<Self, Failure> {
        let open = |path: &Path| {
            let decoder = Decoder::open(path)?;
            Ok(Reel {
                decoder,
                piece: Vec::new(),
                used: 0,
            })
        };
        let mut reels = [open(&sides.before)?, open(&sides.after)?];
        let rate = reels[1].decoder.rate();
        // The clean version knows its length. A very long one does not, but then the other does.
        let length = reels[1]
            .decoder
            .length()
            .or(reels[0].decoder.length())
            .unwrap_or(1);
        let at = (position.clamp(0.0, 1.0) * length as f64) as u64;
        if at > 0 {
            reels[0].decoder.seek(at, Some(&sides.map))?;
            reels[1].decoder.seek(at, None)?;
        }
        Ok(Self {
            reels,
            rate,
            length,
            at,
        })
    }
}

impl Reel {
    /// The next frame for two ears.
    fn next(&mut self) -> Option<[f32; 2]> {
        let channels = self.decoder.channels();
        while self.used == self.piece.len() {
            self.piece.clear();
            self.used = 0;
            if !self.decoder.read(&mut self.piece).unwrap_or(false) {
                return None;
            }
        }
        let frame = &self.piece[self.used..self.used + channels];
        self.used += channels;
        Some(match frame {
            [left, right] => [*left, *right],
            // Of more channels than two, every one is heard, in the middle.
            all => [all.iter().sum::<f32>() / channels as f32; 2],
        })
    }
}

impl Tape for Pair {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn length(&self) -> u64 {
        self.length
    }

    fn position(&self) -> u64 {
        self.at
    }

    fn read(&mut self, frames: &mut Vec<Frame>) {
        for _ in 0..PIECE {
            let [before, after] = &mut self.reels;
            let Some([c, d]) = after.next() else { return };
            let [a, b] = before.next().unwrap_or_default();
            frames.push([a, b, c, d]);
            self.at += 1;
        }
    }
}
