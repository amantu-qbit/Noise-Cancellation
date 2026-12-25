//! Letting only the voice at the microphone through.

use quell::synth::{rms, white_noise, Rng};
use quell::{wav, Alignment, Config, MultiChannelDenoiser, StreamDenoiser};

const RATE: usize = 16_000;

/// A real sentence, said over and over, at this level in dB of full scale.
fn talk(seconds: usize, db: f32) -> Vec<f32> {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/typing_clean.wav");
    let (_, sentence) = wav::read_file(file).unwrap();
    let gain = 10f32.powf(db / 20.0) / rms(&sentence);
    let voice = sentence.iter().map(|x| gain * x).cycle();
    voice.take(seconds * RATE).collect()
}

/// These one after the other, in a room that is not quite silent.
fn in_a_room(parts: &[Vec<f32>]) -> Vec<f32> {
    let mut sound = parts.concat();
    let noise = white_noise(&mut Rng::new(9), sound.len(), 3e-4);
    sound.iter_mut().zip(noise).for_each(|(x, n)| *x += n);
    sound
}

fn process(config: Config, x: &[f32]) -> Vec<f32> {
    let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    stream.process(x, &mut out);
    stream.finish(&mut out);
    out
}

fn plain() -> Config {
    Config::new(RATE as u32)
}

fn seconds(x: &[f32], from: usize, to: usize) -> f32 {
    20.0 * rms(&x[from * RATE..to * RATE]).log10()
}

#[test]
fn others_go_and_the_voice_stays() {
    // The person, somebody at the back of the room, the person again.
    let sound = in_a_room(&[talk(8, -24.0), talk(8, -46.0), talk(8, -24.0)]);
    for better in [false, true] {
        let config = plain().voice_enhancement(better);
        let without = process(config.clone(), &sound);
        let with = process(config.only_near(true), &sound);
        let gone = seconds(&without, 9, 16) - seconds(&with, 9, 16);
        let lost = [(0, 8), (16, 24)].map(|(a, b)| seconds(&without, a, b) - seconds(&with, a, b));
        println!("the other one {gone:.1} dB, the voice {lost:.2?} dB");
        assert!(gone > 10.0, "{gone}");
        assert!(lost.iter().all(|lost| lost.abs() < 0.1), "{lost:?}");
    }
}

#[test]
fn who_leans_back_is_still_heard() {
    let sound = in_a_room(&[talk(8, -24.0), talk(12, -32.0)]);
    let [without, with] = [false, true].map(|on| process(plain().only_near(on), &sound));
    let lost = seconds(&without, 8, 20) - seconds(&with, 8, 20);
    assert!(lost < 0.2, "{lost}");
}

#[test]
fn a_voice_that_stays_softer_comes_back() {
    let sound = in_a_room(&[talk(8, -22.0), talk(60, -44.0)]);
    let [without, with] = [false, true].map(|on| process(plain().only_near(on), &sound));
    assert!(seconds(&without, 10, 14) - seconds(&with, 10, 14) > 10.0);
    let lost = seconds(&without, 58, 68) - seconds(&with, 58, 68);
    assert!(lost < 0.5, "{lost}");
}

#[test]
fn it_goes_on_and_off_and_leaves_nothing_behind() {
    let sound = in_a_room(&[talk(6, -24.0), talk(6, -46.0)]);
    let mut toggled = quell::Denoiser::new(plain()).unwrap();
    let mut never = quell::Denoiser::new(plain()).unwrap();
    let (mut a, mut b) = ([0.0f32; 160], [0.0f32; 160]);
    let mut held_back = 0;
    for (i, frame) in sound.as_chunks::<160>().0.iter().enumerate() {
        match i {
            100 => toggled.set_only_near(true),
            1000 => toggled.set_only_near(false),
            _ => {}
        }
        assert_eq!(toggled.config().only_near, (100..1000).contains(&i));
        toggled.process_frame(frame, &mut a);
        never.process_frame(frame, &mut b);
        if (700..1000).contains(&i) {
            held_back += (rms(&a) < 0.1 * rms(&b)) as usize;
        } else if i > 1002 {
            assert_eq!(a, b, "frame {i}");
        }
    }
    assert!(held_back > 150, "{held_back}");
}

#[test]
fn a_reset_forgets_how_loud_the_voice_is() {
    let mut denoiser = quell::Denoiser::new(plain().only_near(true)).unwrap();
    let mut out = [0.0f32; 160];
    let loud = in_a_room(&[talk(6, -20.0)]);
    for frame in loud.as_chunks::<160>().0 {
        denoiser.process_frame(frame, &mut out);
    }
    denoiser.reset();
    assert!(denoiser.config().only_near);
    let mut fresh = quell::Denoiser::new(plain().only_near(true)).unwrap();
    let mut want = [0.0f32; 160];
    for frame in in_a_room(&[talk(4, -46.0)]).as_chunks::<160>().0 {
        denoiser.process_frame(frame, &mut out);
        fresh.process_frame(frame, &mut want);
        assert_eq!(out, want);
    }
}

#[test]
fn channels_go_silent_together() {
    let sound = in_a_room(&[talk(8, -24.0), talk(6, -46.0)]);
    let stereo: Vec<f32> = sound.iter().flat_map(|x| [*x, 0.3 * x]).collect();
    let config = plain().only_near(true);
    let mut both = MultiChannelDenoiser::new(config, 2, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    both.process(&stereo, &mut out);
    both.finish(&mut out);
    let side = |n: usize| out.iter().skip(n).step_by(2).copied().collect::<Vec<_>>();
    for side in [side(0), side(1)] {
        let level = seconds(&side, 10, 14);
        assert!(level < -58.0, "{level}");
    }
}
