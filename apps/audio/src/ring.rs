//! A ring of sound between one thread that writes and one that reads.
//!
//! Neither side ever waits for the other, nor for the system. Samples are kept as the bits of
//! `f32` in atomics: on the processors that Quell runs on, a relaxed load or store of 32 bits is
//! an ordinary one, and the ring needs no unsafe code.

use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicU32, AtomicU64};
use std::sync::Arc;

/// Keeps the counters of the two sides off each other's cache line, or every write of one thread
/// would slow down the other.
#[repr(align(128))]
#[derive(Default)]
struct Counter(AtomicU64);

struct Ring {
    cells: Box<[AtomicU32]>,
    channels: usize,
    /// Frames the ring holds, a power of two.
    frames: u64,
    written: Counter,
    read: Counter,
}

impl Ring {
    fn cell(&self, frame: u64, channel: usize) -> &AtomicU32 {
        &self.cells[(frame & (self.frames - 1)) as usize * self.channels + channel]
    }

    /// Frames that are in the ring now.
    fn len(&self) -> usize {
        (self.written.0.load(Acquire) - self.read.0.load(Acquire)) as usize
    }
}

/// Make a ring for at least `frames` frames of `channels` samples each.
pub fn ring(frames: usize, channels: usize) -> (Writer, Reader) {
    let frames = frames.max(1).next_power_of_two();
    let ring = Arc::new(Ring {
        cells: (0..frames * channels).map(|_| AtomicU32::new(0)).collect(),
        channels,
        frames: frames as u64,
        written: Counter::default(),
        read: Counter::default(),
    });
    (Writer(ring.clone()), Reader(ring))
}

/// The end of a ring that sound goes into.
pub struct Writer(Arc<Ring>);

impl Writer {
    /// Channels of a frame.
    pub fn channels(&self) -> usize {
        self.0.channels
    }

    /// Frames there is room for.
    pub fn free(&self) -> usize {
        self.0.frames as usize - self.0.len()
    }

    /// Frames ever written.
    pub fn written(&self) -> u64 {
        self.0.written.0.load(Relaxed)
    }

    /// Write interleaved samples, as many whole frames as there is room for, and return how many
    /// frames that were.
    pub fn write(&mut self, mut samples: impl ExactSizeIterator<Item = f32>) -> usize {
        let frames = samples.len() / self.channels();
        self.write_with(frames, |_, _| samples.next().unwrap_or(0.0))
    }

    /// Write `frames` frames, or as many as there is room for, and return how many that were.
    /// `sample` is asked for every sample by its frame and its channel, in this order.
    pub fn write_with(
        &mut self,
        frames: usize,
        mut sample: impl FnMut(usize, usize) -> f32,
    ) -> usize {
        let frames = frames.min(self.free());
        let start = self.written();
        for frame in 0..frames {
            for channel in 0..self.channels() {
                let cell = self.0.cell(start + frame as u64, channel);
                cell.store(sample(frame, channel).to_bits(), Relaxed);
            }
        }
        self.0.written.0.store(start + frames as u64, Release);
        frames
    }
}

/// The end of a ring that sound comes out of.
pub struct Reader(Arc<Ring>);

impl Reader {
    /// Channels of a frame.
    pub fn channels(&self) -> usize {
        self.0.channels
    }

    /// Frames waiting to be read.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Frames ever read or skipped.
    pub fn read_so_far(&self) -> u64 {
        self.0.read.0.load(Relaxed)
    }

    /// Look at a sample that is waiting, `frame` frames from the front. What lies further back
    /// than [`len`](Self::len) is old sound.
    pub fn peek(&self, frame: usize, channel: usize) -> f32 {
        let frame = self.read_so_far() + frame as u64;
        f32::from_bits(self.0.cell(frame, channel).load(Relaxed))
    }

    /// Give up the first `frames` frames, or all there are, and return how many that were.
    pub fn skip(&mut self, frames: usize) -> usize {
        let frames = frames.min(self.len());
        self.0
            .read
            .0
            .store(self.read_so_far() + frames as u64, Release);
        frames
    }

    /// Move the first frames into `out`, interleaved, as many as fit or as there are, and return
    /// how many that were.
    pub fn read(&mut self, out: &mut [f32]) -> usize {
        let channels = self.channels();
        let frames = (out.len() / channels).min(self.len());
        for (frame, out) in out.chunks_exact_mut(channels).take(frames).enumerate() {
            for (channel, out) in out.iter_mut().enumerate() {
                *out = self.peek(frame, channel);
            }
        }
        self.skip(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_comes_out_in_the_order_it_went_in() {
        let (mut writer, mut reader) = ring(5, 2);
        assert_eq!(
            (writer.free(), reader.len()),
            (8, 0),
            "rounded up to a power of two"
        );
        let mut next = (0..).map(|i| i as f32);
        let mut expected = 0.0;
        for round in 0..50 {
            let frames = round % 7;
            let samples: Vec<f32> = next.by_ref().take(2 * frames).collect();
            assert_eq!(writer.write(samples.iter().copied()), frames);
            let mut out = [0.0; 14];
            assert_eq!(reader.read(&mut out), frames);
            for sample in &out[..2 * frames] {
                assert_eq!(*sample, expected);
                expected += 1.0;
            }
        }
        assert_eq!(writer.written(), reader.read_so_far());
    }

    #[test]
    fn a_full_ring_takes_whole_frames_only() {
        let (mut writer, mut reader) = ring(4, 3);
        assert_eq!(
            writer.write([1.0; 11].into_iter()),
            3,
            "the last frame lacks a sample"
        );
        assert_eq!(writer.write([2.0; 9].into_iter()), 1, "one more fits");
        assert_eq!((writer.free(), reader.len()), (0, 4));
        assert_eq!((reader.peek(2, 2), reader.peek(3, 0)), (1.0, 2.0));
        assert_eq!(reader.skip(9), 4, "there are no more than four");
        assert_eq!(reader.read(&mut [0.0; 3]), 0);
    }

    #[test]
    fn two_threads_lose_nothing() {
        const COUNT: usize = 300_000;
        let (mut writer, mut reader) = ring(64, 1);
        let sender = std::thread::spawn(move || {
            let mut sent = 0;
            while sent < COUNT {
                let end = COUNT.min(sent + 1 + sent % 40);
                sent += writer.write((sent..end).map(|i| i as f32));
                std::hint::spin_loop();
            }
        });
        let mut received = 0;
        let mut block = [0.0; 37];
        while received < COUNT {
            let count = reader.read(&mut block);
            for sample in &block[..count] {
                assert_eq!(*sample, received as f32);
                received += 1;
            }
            std::thread::yield_now();
        }
        sender.join().unwrap();
    }
}
