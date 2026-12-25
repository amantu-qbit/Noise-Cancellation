//! One channel out of the several that a microphone may have.

/// Mixes the channels of a microphone, except for those that carry no signal.
///
/// Many interfaces hand out two channels with the microphone on one of them. An average of both
/// would be half as loud as the microphone and carry the hiss of the open input. Others deliver
/// the same signal twice, the second time upside down, and an average of these would be silence.
///
/// Which channel has the microphone shows only while somebody speaks. In a pause there is nothing
/// but noise on all of them, and the open input may well be the louder one.
///
/// Interfaces with more channels have their microphones on the first two, and often what the
/// computer plays on later ones. Nobody in a call shall hear that, so those are not even looked at.
pub struct Mixer {
    /// All channels that the microphone has.
    count: usize,
    /// Those that are looked at.
    channels: Vec<Channel>,
    /// The one that is used in any case. The other one may join it.
    main: usize,
    /// The power that both share, over half a second of speech.
    common: f32,
    /// Whether nobody has spoken so far.
    silent: bool,
}

#[derive(Clone)]
struct Channel {
    /// The loudest that the channel has lately been, as power.
    level: f32,
    /// The quietest that it has lately been, which is its noise.
    quiet: f32,
    /// Whether it is far louder than its noise just now.
    speaks: bool,
    /// Its power over half a second of speech.
    power: f32,
    used: bool,
    gain: f32,
}

/// Decrease of `level` per block of 10 ms with speech, and increase of `quiet`: 3 dB in a second.
const DECAY: f32 = 0.993;
/// How far above its noise a channel is while somebody speaks into it, as power: 10 dB. The hiss and
/// the hum of an open input change by much less.
const VOICE: f32 = 10.0;
/// What is softer than this is not taken for noise but for silence: -90 dBFS.
const SILENCE: f32 = 1e-9;
/// How much louder than the main channel the other one has to be to take its place, as power: 3 dB.
/// Of two that are equally loud, now this one is a little louder and now that one.
const LOUDER: f32 = 2.0;
/// How far below the main channel a channel has to be before it is left out, as power: 32 dB.
const LEFT_OUT: f32 = 6e-4;
/// How close it has to come to be taken in again: 26 dB.
const TAKEN_IN: f32 = 2.5e-3;
/// A channel that agrees less than this with the main one would cancel it.
const OPPOSED: f32 = -0.6;
/// The part of the way to its new value that a gain goes in a block of 10 ms.
const GLIDE: f32 = 0.1;
/// Channels that may have a microphone.
const INPUTS: usize = 2;

impl Mixer {
    pub fn new(count: usize) -> Self {
        let channel = Channel {
            level: 0.0,
            quiet: f32::INFINITY,
            speaks: false,
            power: 0.0,
            used: false,
            gain: 0.0,
        };
        Self {
            count,
            channels: vec![channel; count.min(INPUTS)],
            main: 0,
            common: 0.0,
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
        let now = [power(0, 0), power(1, 1)];
        for (channel, now) in self.channels.iter_mut().zip(now) {
            channel.quiet = now.min(channel.quiet / DECAY).max(SILENCE);
            channel.speaks = now > VOICE * channel.quiet;
        }
        let spoken = self.channels.iter().any(|channel| channel.speaks);
        for (channel, now) in self.channels.iter_mut().zip(now) {
            if spoken {
                channel.level *= DECAY;
                channel.power += 0.02 * (now - channel.power);
            }
            channel.level = channel.level.max(now);
        }
        if spoken {
            self.common += 0.02 * (power(0, 1) - self.common);
        }

        let [main, other] = [self.main, 1 - self.main].map(|i| &self.channels[i]);
        let louder = other.level > LOUDER * main.level;
        let opposed = self.common < OPPOSED * (main.power * other.power).sqrt();
        // Until somebody speaks, the louder channel is the better guess. Whoever is the first to do
        // so is right, even if the hum of the other channel is louder than the beginning of a word.
        let guess = self.silent && !main.speaks && (louder || other.speaks);
        if guess || (louder && other.speaks) {
            self.main = 1 - self.main;
        }
        let top = self.channels[self.main].level;
        for (i, channel) in self.channels.iter_mut().enumerate() {
            let near = channel.level > top * if channel.used { LEFT_OUT } else { TAKEN_IN };
            // Only a voice brings a channel in, and none stays from before the first word.
            let heard = channel.speaks || (channel.used && !self.silent);
            channel.used = i == self.main || (heard && near && !opposed);
        }

        let used = self.channels.iter().filter(|channel| channel.used).count() as f32;
        out.fill(0.0);
        for (i, channel) in self.channels.iter_mut().enumerate() {
            let wanted = if channel.used { 1.0 / used } else { 0.0 };
            // There is nothing to glide from before the first word.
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
        self.silent &= !spoken;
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

    /// Somebody who begins to speak after 2 s, and again after a long pause, both times softly.
    fn two_sentences() -> Vec<f32> {
        let pause = |seconds: usize| vec![0.0; seconds * 48_000];
        let sentence: Vec<f32> = voice(3)
            .iter()
            .enumerate()
            .map(|(i, sample)| sample * (i as f32 / 24e3).min(1.0).powi(2))
            .collect();
        [pause(2), sentence.clone(), pause(15), sentence].concat()
    }

    /// `voice` times `gain`, and the hiss of a microphone.
    fn recorded(voice: &[f32], gain: f32, seed: u64) -> Vec<f32> {
        let hiss = white_noise(&mut Rng::new(seed), voice.len(), 2e-4);
        voice.iter().zip(hiss).map(|(v, h)| gain * v + h).collect()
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
        // The microphone may also be opened in the middle of a word.
        let (voice, nothing) = (&voice[9_600..], &nothing[9_600..]);
        assert!(rms(&voice[..480]) > 0.01);
        assert!(difference(&mix(&[nothing, voice]), voice) < -100.0);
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
    fn no_word_begins_softer_because_of_an_open_input() {
        let mut voice = recorded(&two_sentences(), 0.1, 1);
        let mut hiss = white_noise(&mut Rng::new(2), voice.len(), 1e-4);
        // For a moment nothing at all comes from the device.
        voice[12 * 48_000..13 * 48_000].fill(0.0);
        hiss[12 * 48_000..13 * 48_000].fill(0.0);
        let hum: Vec<f32> = (0..voice.len())
            .map(|i| 0.05 * (50.0 * i as f32 / 48e3 % 1.0 * std::f32::consts::TAU).sin())
            .collect();
        let mut crackling = hiss.clone();
        for sample in &mut crackling[10 * 48_000..][..960] {
            *sample *= 5.0;
        }
        let speech = 2 * 48_000 + 12_000..;
        for open in [hiss, hum, crackling] {
            for mixed in [mix(&[&voice, &open]), mix(&[&open, &voice])] {
                let rest = difference(&mixed[speech.clone()], &voice[speech.clone()]);
                assert!(rest < -60.0, "off by {rest:.0} dB");
            }
        }
    }

    #[test]
    fn a_voice_that_is_there_twice_but_upside_down_does_not_come_and_go() {
        let voice = two_sentences();
        for gain in [0.0495, 0.05, 0.0505] {
            let channels = [recorded(&voice, 0.05, 1), recorded(&voice, -gain, 2)];
            let mixed = mix(&[&channels[0], &channels[1]]);
            let rest = channels.map(|channel| difference(&mixed, &channel));
            assert!(rest[0].min(rest[1]) < -60.0, "off by {rest:.0?} dB");
        }
    }

    #[test]
    fn whoever_speaks_into_the_other_channel_is_heard() {
        let second = 48_000;
        let nothing = vec![0.0; 15 * second];
        let first = recorded(&[&voice(3), &nothing[..]].concat(), 0.3, 1);
        let other = recorded(&[&nothing[..3 * second], &voice(15)].concat(), 1.0, 2);
        let mixed = mix(&[&first, &other]);
        let gain = |time: std::ops::Range<usize>| rms(&mixed[time.clone()]) / rms(&other[time]);
        let [soon, later] = [gain(4 * second..5 * second), gain(17 * second..18 * second)];
        assert!(
            soon > 0.45 && later > 0.99,
            "a gain of {soon:.2}, then of {later:.2}"
        );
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
