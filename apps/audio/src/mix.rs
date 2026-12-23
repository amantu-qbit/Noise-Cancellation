//! One channel out of the several that a microphone may have.

/// Mixes the channels of a microphone, except for those that carry no signal.
///
/// Many interfaces hand out two channels with the microphone on one of them. An average of both
/// would be half as loud as the microphone and carry the hiss of the open input. Others deliver
/// the same signal twice, the second time upside down, and an average of these would be silence.
///
/// Interfaces with more channels have their microphones on the first two, and often what the
/// computer plays on later ones. Nobody in a call shall hear that, so those are not even looked at.
pub struct Mixer {
    /// All channels that the microphone has.
    count: usize,
    /// Those that are looked at.
    channels: Vec<Channel>,
    /// Whether nothing but silence has come so far.
    silent: bool,
}

#[derive(Clone)]
struct Channel {
    /// The loudest that the channel has lately been, as power.
    level: f32,
    /// Its power, and that which it shares with the loudest channel, both over half a second.
    power: f32,
    common: f32,
    used: bool,
    gain: f32,
}

/// Decrease of `level` per block of 10 ms: 3 dB in a second, less than a pause between sentences.
const DECAY: f32 = 0.993;
/// How far below the loudest channel a channel has to be before it is left out, as power: 32 dB.
const LEFT_OUT: f32 = 6e-4;
/// How close it has to come to be taken in again: 26 dB.
const TAKEN_IN: f32 = 2.5e-3;
/// Channels that agree less than this with the loudest one would cancel it.
const OPPOSED: f32 = -0.6;
/// The part of the way to its new value that a gain goes in a block of 10 ms.
const GLIDE: f32 = 0.1;
/// Channels that may have a microphone.
const INPUTS: usize = 2;

impl Mixer {
    pub fn new(count: usize) -> Self {
        let channels = count.min(INPUTS);
        let gain = 1.0 / channels as f32;
        let channel = Channel {
            level: 0.0,
            power: 0.0,
            common: 0.0,
            used: true,
            gain,
        };
        Self {
            count,
            channels: vec![channel; channels],
            silent: true,
        }
    }

    /// Mix `frames`, 10 ms of interleaved samples, into `out`.
    pub fn mix(&mut self, frames: &[f32], out: &mut [f32]) {
        let count = self.count;
        if count == 1 {
            out.copy_from_slice(frames);
            return;
        }
        let share = 1.0 / out.len() as f32;
        let power = |a: usize, b: usize| -> f32 {
            share
                * frames
                    .chunks_exact(count)
                    .map(|frame| frame[a] * frame[b])
                    .sum::<f32>()
        };
        for (i, channel) in self.channels.iter_mut().enumerate() {
            let now = power(i, i);
            channel.level = now.max(channel.level * DECAY);
            channel.power += 0.02 * (now - channel.power);
        }
        let level = |i: &usize| self.channels[*i].level;
        let loudest = (0..self.channels.len())
            .max_by(|a, b| level(a).total_cmp(&level(b)))
            .unwrap_or(0);
        let (top, reference) = (self.channels[loudest].level, self.channels[loudest].power);
        if top > 0.0 {
            for (i, channel) in self.channels.iter_mut().enumerate() {
                channel.common += 0.02 * (power(i, loudest) - channel.common);
                let near = channel.level > top * if channel.used { LEFT_OUT } else { TAKEN_IN };
                let opposed = channel.common < OPPOSED * (channel.power * reference).sqrt();
                channel.used = near && !opposed;
            }
        }

        let used = self.channels.iter().filter(|channel| channel.used).count() as f32;
        out.fill(0.0);
        for (i, channel) in self.channels.iter_mut().enumerate() {
            let wanted = if channel.used { 1.0 / used } else { 0.0 };
            // There is nothing to glide from before the first sound.
            let from = if self.silent { wanted } else { channel.gain };
            channel.gain = from + GLIDE * (wanted - from);
            if (wanted - channel.gain).abs() < 1e-3 {
                channel.gain = wanted;
            }
            let rise = share * (channel.gain - from);
            for (n, (out, frame)) in out.iter_mut().zip(frames.chunks_exact(count)).enumerate() {
                *out += frame[i] * (from + rise * n as f32);
            }
        }
        self.silent &= top == 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quell::synth::{rms, speech_like, white_noise, Rng};

    const FRAME: usize = 480;

    fn mix(channels: &[&[f32]]) -> Vec<f32> {
        let mut mixer = Mixer::new(channels.len());
        let mut out = vec![0.0; channels[0].len()];
        for (block, out) in out.as_chunks_mut::<FRAME>().0.iter_mut().enumerate() {
            let frames = (block * FRAME..(block + 1) * FRAME)
                .flat_map(|i| channels.iter().map(move |channel| channel[i]));
            mixer.mix(&frames.collect::<Vec<_>>(), out);
        }
        out
    }

    fn voice(seconds: usize) -> Vec<f32> {
        speech_like(&mut Rng::new(3), 48_000, seconds * 48_000)
    }

    /// How much `a` differs from `b`, in dB.
    fn difference(a: &[f32], b: &[f32]) -> f32 {
        let rest: Vec<f32> = a.iter().zip(b).map(|(a, b)| a - b).collect();
        20.0 * (rms(&rest) / rms(b)).max(1e-9).log10()
    }

    #[test]
    fn equal_channels_stay_as_loud_as_one() {
        let voice = voice(3);
        assert_eq!(mix(&[&voice]), voice);
        assert!(difference(&mix(&[&voice, &voice]), &voice) < -100.0);
        assert!(difference(&mix(&[voice.as_slice(); 5]), &voice) < -100.0);
    }

    #[test]
    fn a_channel_without_signal_is_left_out_from_the_first_word() {
        let voice = voice(5);
        let nothing = vec![0.0; voice.len()];
        assert!(difference(&mix(&[&voice, &nothing]), &voice) < -100.0);
        assert!(difference(&mix(&[&nothing, &voice, &nothing]), &voice) < -100.0);
    }

    #[test]
    fn what_the_computer_plays_on_later_channels_is_never_mixed_in() {
        let voice = voice(5);
        let music: Vec<f32> = voice.iter().rev().map(|sample| 2.0 * sample).collect();
        let nothing = vec![0.0; voice.len()];
        assert_eq!(mix(&[&voice, &nothing, &music, &music]), voice);
        // Not even if the microphone is turned off.
        assert_eq!(mix(&[&nothing, &nothing, &music, &music]), nothing);
    }

    #[test]
    fn the_hiss_of_an_open_input_is_left_out() {
        let voice = voice(5);
        let hiss = white_noise(&mut Rng::new(1), voice.len(), 1e-4);
        let mixed = mix(&[&voice, &hiss]);
        let second = 48_000;
        let rest = difference(&mixed[second..], &voice[second..]);
        assert!(rest < -60.0, "the hiss is at {rest:.0} dB");
    }

    #[test]
    fn channels_that_would_cancel_each_other_do_not() {
        let voice = voice(5);
        let opposed: Vec<f32> = voice.iter().map(|sample| -0.8 * sample).collect();
        let mixed = mix(&[&voice, &opposed]);
        let second = 48_000;
        let rest = difference(&mixed[second..], &voice[second..]);
        assert!(rest < -40.0, "off by {rest:.0} dB");
    }

    #[test]
    fn a_channel_joins_and_leaves_without_a_click() {
        let count = 12 * 48_000;
        let tone = |hz: f32| {
            (0..count)
                .map(move |i| 0.3 * (hz * i as f32 / 48e3 % 1.0 * std::f32::consts::TAU).sin())
        };
        let steady: Vec<f32> = tone(200.0).collect();
        // The second channel is switched on after two seconds and off after six.
        let guest: Vec<f32> = tone(200.0)
            .enumerate()
            .map(|(i, sample)| {
                if (96_000..288_000).contains(&i) {
                    sample
                } else {
                    0.0
                }
            })
            .collect();
        let mixed = mix(&[&steady, &guest]);
        let steepest = mixed
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        // The tone itself rises by 0.0079 per sample.
        assert!(steepest < 0.01, "a step of {steepest}");
        assert!((rms(&mixed[4 * 48_000..5 * 48_000]) - rms(&steady)).abs() < 1e-3);
        assert!((rms(&mixed[..48_000]) - rms(&steady)).abs() < 1e-3);
    }
}
