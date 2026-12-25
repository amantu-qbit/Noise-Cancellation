//! What voice enhancement does, and what it must not do.

use quell::synth::{pink_noise, rms, white_noise, Rng};
use quell::{wav, Alignment, Config, Denoiser, Model, MultiChannelDenoiser, StreamDenoiser};
use std::f32::consts::TAU;

const RATE: u32 = 16_000;

/// A real sentence, said over and over with a short pause in between, at the
/// level `db` while somebody speaks.
fn talk(seconds: usize, db: f32) -> Vec<f32> {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/typing_clean.wav");
    let (spec, sentence) = wav::read_file(file).unwrap();
    assert_eq!(spec.sample_rate, RATE);
    let gain = 10f32.powf((db - level(&sentence)) / 20.0);
    let voice: Vec<f32> = sentence.iter().map(|x| gain * x).collect();
    voice
        .into_iter()
        .cycle()
        .take(seconds * RATE as usize)
        .collect()
}

/// The power while somebody speaks, in dB of full scale: that of all pieces
/// of 20 ms that are not much quieter than the loudest.
fn level(x: &[f32]) -> f32 {
    let powers: Vec<f32> = x.chunks(320).map(|c| rms(c).powi(2)).collect();
    let loudest = powers.iter().fold(0.0f32, |m, &p| m.max(p));
    let spoken: Vec<f32> = powers.into_iter().filter(|&p| p > 3e-3 * loudest).collect();
    10.0 * (spoken.iter().sum::<f32>() / spoken.len() as f32).log10()
}

fn process(config: Config, x: &[f32]) -> Vec<f32> {
    let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    stream.process(x, &mut out);
    stream.finish(&mut out);
    assert_eq!(out.len(), x.len());
    out
}

fn better(model: Model) -> Config {
    Config::new(RATE).model(model).voice_enhancement(true)
}

/// Power at some frequencies, in dB, the mean taken off.
fn tone(x: &[f32]) -> Vec<f32> {
    let bands = [200.0, 300.0, 500.0, 800.0, 1250.0, 2000.0, 3150.0, 5000.0];
    let mut powers = Vec::new();
    for middle in bands {
        let mut power = 0.0;
        for step in 0..12 {
            let hz = middle * (0.8 + 0.035 * step as f32);
            for piece in x.as_chunks::<512>().0 {
                let (mut re, mut im) = (0.0, 0.0);
                for (n, &v) in piece.iter().enumerate() {
                    let window = 1.0 - (TAU * n as f32 / 512.0).cos();
                    let phase = TAU * hz * n as f32 / RATE as f32;
                    re += v * window * phase.cos();
                    im += v * window * phase.sin();
                }
                power += re * re + im * im;
            }
        }
        powers.push(10.0 * power.log10());
    }
    let mean = powers.iter().sum::<f32>() / powers.len() as f32;
    powers.iter().map(|p| p - mean).collect()
}

fn apart(a: &[f32], b: &[f32]) -> f32 {
    let (a, b) = (tone(a), tone(b));
    let square = a.iter().zip(&b).map(|(a, b)| (a - b).powi(2)).sum::<f32>();
    (square / a.len() as f32).sqrt()
}

/// Everything above (`up`) or below `hz` gets louder by `db`.
fn shelf(x: &[f32], hz: f32, db: f32, up: bool) -> Vec<f32> {
    let pole = (-TAU * hz / RATE as f32).exp();
    let gain = 10f32.powf(db / 20.0);
    let mut low = 0.0;
    x.iter()
        .map(|&x| {
            low += (1.0 - pole) * (x - low);
            if up {
                low + gain * (x - low)
            } else {
                gain * low + (x - low)
            }
        })
        .collect()
}

#[test]
fn a_dull_and_a_boomy_microphone_come_closer_to_a_good_one() {
    let good = talk(30, -20.0);
    let half = good.len() / 2;
    let kept = process(better(Model::Neural), &good);
    let changed = apart(&kept[half..], &good[half..]);
    println!("a good microphone: {changed:.1} dB away from itself");
    for (name, heard) in [
        ("dull", shelf(&good, 1200.0, -16.0, true)),
        ("boomy", shelf(&good, 300.0, 14.0, false)),
        ("harsh", shelf(&good, 3000.0, 14.0, true)),
    ] {
        let heard: Vec<f32> = heard.iter().map(|x| 0.2 * x).collect();
        let out = process(better(Model::Neural), &heard);
        let before = apart(&heard[half..], &good[half..]);
        let after = apart(&out[half..], &kept[half..]);
        println!("{name}: {before:.1} -> {after:.1} dB");
        assert!(after < 0.75 * before, "{name}: {before:.1} -> {after:.1}");
    }
}

#[test]
fn a_good_microphone_at_a_good_level_stays_almost_as_it_is() {
    let good = talk(20, -21.0);
    let plain = process(Config::new(RATE), &good);
    let out = process(better(Model::Neural), &good);
    let late = good.len() / 2..;
    let (tone, level) = (
        apart(&out[late.clone()], &plain[late.clone()]),
        level(&out[late.clone()]) - level(&plain[late]),
    );
    println!("tone {tone:.1} dB, level {level:+.1} dB");
    // One sentence has not quite the spectrum of a whole conversation.
    assert!(tone < 2.5 && level.abs() < 2.0, "{tone}, {level}");
}

/// Somebody at the back of the room, while the one at the microphone listens.
#[test]
fn others_are_not_brought_to_the_front() {
    let second = RATE as usize;
    let mut call = talk(20, -36.0);
    let others = talk(8, -52.0);
    call[12 * second..].copy_from_slice(&others);
    let plain = process(Config::new(RATE), &call);
    let out = process(better(Model::Neural), &call);
    let gain = |from: usize, to: usize| {
        let part = from * second..to * second;
        level(&out[part.clone()]) - level(&plain[part])
    };
    let (voice, others) = (gain(6, 12), gain(14, 20));
    println!("voice {voice:+.1} dB, others {others:+.1} dB");
    assert!(voice > 12.0 && others < 1.0, "{voice}, {others}");
}

/// The one at the microphone leans back for a while, or lowers the voice.
#[test]
fn a_softer_voice_is_still_the_same_voice() {
    let second = RATE as usize;
    for softer in [4.0f32, 6.0, 8.0] {
        let mut call = talk(26, -36.0);
        let gain = 10f32.powf(-softer / 20.0);
        call[12 * second..20 * second]
            .iter_mut()
            .for_each(|x| *x *= gain);
        let plain = process(Config::new(RATE), &call);
        let out = process(better(Model::Neural), &call);
        let gains: Vec<f32> = (8 * second..26 * second)
            .step_by(second / 2)
            .map(|at| {
                let part = at..at + second / 2;
                level(&out[part.clone()]) - level(&plain[part])
            })
            .collect();
        println!("{softer} dB softer: {gains:.0?}");
        assert!(gains.iter().all(|&g| g > 9.0), "{softer}: {gains:.1?}");
    }
}

#[test]
fn quiet_and_loud_voices_reach_the_same_level_within_three_seconds() {
    for model in Model::ALL {
        for db in [-37.0f32, -30.0, -20.0, -9.0] {
            let voice: Vec<f32> = talk(12, db).iter().map(|x| x.clamp(-1.0, 1.0)).collect();
            let out = process(better(model), &voice);
            for (from, to) in [(3, 6), (6, 12)] {
                let heard = level(&out[from * RATE as usize..to * RATE as usize]);
                println!("{model}, {db} dB, {from} to {to} s: {heard:.1} dB");
                // The statistical model lifts by 10 dB at the most.
                let want = match model {
                    Model::Neural => -20.0,
                    Model::Statistical => (db + 10.0).min(-20.0),
                };
                assert!((heard - want).abs() < 4.0, "{model}, {db} dB: {heard:.1}");
            }
        }
    }
}

#[test]
fn neither_noise_nor_a_pause_is_made_louder() {
    let mut rng = Rng::new(5);
    let second = RATE as usize;
    for model in Model::ALL {
        // A room that hisses, and half of the hiss is to stay.
        let config = Config::new(RATE).model(model).attenuation_limit_db(6.0);
        let hiss = pink_noise(&mut rng, 30 * second, 0.002);
        let plain = process(config.clone(), &hiss);
        let out = process(config.clone().voice_enhancement(true), &hiss);
        let (before, after) = (rms(&plain[second..]), rms(&out[second..]));
        println!("{model}: noise {before:.5} -> {after:.5}");
        assert!(after < 1.02 * before, "{model}: {before} -> {after}");

        // The same after a quiet voice that is lifted by a lot.
        let mut call = talk(10, -38.0);
        call.resize(20 * second, 0.0);
        let call: Vec<f32> = call.iter().zip(&hiss).map(|(v, n)| v + 0.3 * n).collect();
        let plain = process(config.clone(), &call);
        let out = process(config.voice_enhancement(true), &call);
        let talking = 5 * second..10 * second;
        assert!(rms(&out[talking.clone()]) > 2.0 * rms(&plain[talking]));
        let (before, after) = (rms(&plain[12 * second..]), rms(&out[12 * second..]));
        println!("{model}: pause {before:.5} -> {after:.5}");
        assert!(after < 1.02 * before, "{model}: {before} -> {after}");
    }
    let silence = process(better(Model::Neural), &vec![0.0; second]);
    assert!(silence.iter().all(|&x| x == 0.0));
}

#[test]
fn nothing_gets_over_the_ceiling() {
    let mut rng = Rng::new(9);
    for rate in [8_000u32, 16_000, 44_100, 48_000, 96_000, 192_000] {
        for model in Model::ALL {
            let config = Config::new(rate)
                .model(model)
                .attenuation_limit_db(0.0)
                .voice_enhancement(true);
            let mut denoiser = Denoiser::new(config).unwrap();
            let hop = denoiser.frame_size();
            let mut out = vec![0.0f32; hop];
            let mut pcm = vec![0i16; hop];
            for frame in 0..400 {
                let mut input = match frame / 50 {
                    0 | 4 => white_noise(&mut rng, hop, 0.01),
                    1 => vec![f32::MAX; hop],
                    2 | 5 => (0..hop)
                        .map(|i| {
                            if (i * 20 / hop).is_multiple_of(2) {
                                1.0
                            } else {
                                -1.0
                            }
                        })
                        .collect(),
                    3 => white_noise(&mut rng, hop, 3.0),
                    _ => vec![0.0; hop],
                };
                if frame % 7 == 0 {
                    input[hop / 3] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][frame % 3];
                }
                let info = denoiser.process_frame(&input, &mut out);
                assert!(info.speech_probability.is_finite());
                let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
                assert!(
                    out.iter().all(|x| x.is_finite()) && peak <= 0.892,
                    "{rate} Hz, {model}, frame {frame}: {peak}"
                );
            }
            denoiser.process_frame_i16(&vec![i16::MIN; hop], &mut pcm);
            assert!(pcm.iter().all(|x| x.unsigned_abs() <= 29_230));
        }
    }
}

/// A microphone that is turned up too far cuts the voice off, and what is left
/// of it without the noise reaches further than that.
#[test]
fn full_scale_is_the_ceiling_without_it_where_that_is_wanted() {
    let mut rng = Rng::new(3);
    let voice: Vec<f32> = talk(10, -6.0)
        .iter()
        .zip(pink_noise(&mut rng, 10 * RATE as usize, 0.1))
        .map(|(v, n)| (v + n).clamp(-1.0, 1.0))
        .collect();
    let mut plain = Denoiser::new(Config::new(RATE)).unwrap();
    let mut held = Denoiser::new(Config::new(RATE)).unwrap();
    held.set_ceiling(true);
    let (mut want, mut got) = (vec![0.0f32; 160], vec![0.0f32; 160]);
    let (mut over, mut same) = (0, 0);
    for (i, frame) in voice.as_chunks::<160>().0.iter().enumerate() {
        plain.process_frame(frame, &mut want);
        held.process_frame(frame, &mut got);
        let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak(&got) <= 1.0, "frame {i}: {}", peak(&got));
        over += (peak(&want) > 1.0) as usize;
        same += (got == want) as usize;
    }
    println!("{over} of 1000 frames are above full scale, {same} are left alone");
    assert!(over > 10 && same > 700, "{over}, {same}");
}

/// A loud voice is turned down, not cut off: next to nothing is added to it.
#[test]
fn a_limited_tone_stays_a_tone() {
    let config = Config::new(RATE)
        .model(Model::Statistical)
        .attenuation_limit_db(0.0)
        .voice_enhancement(true);
    let tone: Vec<f32> = (0..RATE * 4)
        .map(|n| 1.8 * (TAU * 200.0 * n as f32 / RATE as f32).sin())
        .collect();
    let out = process(config, &tone);
    let out = &out[2 * RATE as usize..3 * RATE as usize];
    // What is left when the tone is taken out.
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (n, &x) in out.iter().enumerate() {
        let phase = TAU as f64 * 200.0 * n as f64 / RATE as f64;
        re += x as f64 * phase.cos();
        im += x as f64 * phase.sin();
    }
    let all: f64 = out.iter().map(|&x| (x as f64).powi(2)).sum();
    let rest = 1.0 - 2.0 * (re * re + im * im) / out.len() as f64 / all;
    println!("distortion {:.4}", rest.max(0.0).sqrt());
    assert!(rest < 1e-4, "{rest}");
}

#[test]
fn it_goes_on_and_off_without_a_click_and_leaves_nothing_behind() {
    for model in Model::ALL {
        // A steady tone, so that every click stands out.
        let config = Config::new(RATE).model(model).attenuation_limit_db(0.0);
        let tone: Vec<f32> = (0..RATE * 6)
            .map(|n| 1.2 * (TAU * 150.0 * n as f32 / RATE as f32).sin())
            .collect();
        let mut plain = Denoiser::new(config.clone()).unwrap();
        let mut toggled = Denoiser::new(config).unwrap();
        let (mut want, mut got) = (vec![0.0f32; 160], vec![0.0f32; 160]);
        let mut all = Vec::new();
        for (i, frame) in tone.as_chunks::<160>().0.iter().enumerate() {
            if i % 100 == 50 {
                toggled.set_voice_enhancement(i % 200 == 50);
                assert_eq!(toggled.config().voice_enhancement, i % 200 == 50);
            }
            plain.process_frame(frame, &mut want);
            toggled.process_frame(frame, &mut got);
            // It is over a second after it was turned off, at the latest.
            if i < 50 || i % 200 == 49 {
                assert_eq!(got, want, "{model}, frame {i}");
            }
            all.extend_from_slice(&got);
        }
        // The tone bends by so much at the most; a click would be sharper.
        let sharpest = all
            .windows(3)
            .skip(1600)
            .map(|w| (w[0] - 2.0 * w[1] + w[2]).abs());
        let sharpest = sharpest.fold(0.0, f32::max);
        let bend = 1.2 * (TAU * 150.0 / RATE as f32).powi(2);
        println!("{model}: {sharpest:.5} against {bend:.5}");
        assert!(sharpest < 1.5 * bend, "{model}: {sharpest} against {bend}");
    }
}

#[test]
fn a_reset_forgets_the_voice() {
    let voice = talk(6, -35.0);
    let config = better(Model::Neural);
    let mut stream = StreamDenoiser::new(config, Alignment::Streaming).unwrap();
    let (mut first, mut second) = (Vec::new(), Vec::new());
    stream.process(&voice, &mut first);
    stream.reset();
    stream.process(&voice, &mut second);
    assert_eq!(first, second);
}

/// Another denoiser takes over, or the next call begins: the voice is at its
/// level from the first word.
#[test]
fn what_was_learned_can_be_handed_on() {
    let second = RATE as usize;
    // Quiet, but no more than what the statistical model can make up for.
    let voice = shelf(&talk(16, -27.0), 1200.0, -10.0, true);
    let run = |denoiser: &mut Denoiser, sound: &[f32]| {
        let mut out = vec![0.0; sound.len()];
        let frames = sound.as_chunks::<160>().0.iter();
        for (frame, out) in frames.zip(out.as_chunks_mut::<160>().0) {
            denoiser.process_frame(frame, out);
        }
        out
    };
    for (from, to) in [
        (Model::Neural, Model::Neural),
        (Model::Neural, Model::Statistical),
        (Model::Statistical, Model::Neural),
    ] {
        let mut first = Denoiser::new(better(from)).unwrap();
        run(&mut first, &voice[..13 * second]);
        let learned = first.voice();
        let goes_on = run(&mut first, &voice[13 * second..]);
        for learned in [learned.clone(), learned.for_later()] {
            let mut next = Denoiser::new(better(to)).unwrap();
            next.set_voice(&learned);
            let out = run(&mut next, &voice[13 * second..]);
            let anew = Denoiser::new(better(to)).unwrap();
            let anew = run(&mut { anew }, &voice[13 * second..]);
            // How far each second is from what the first one would have made.
            let away = |x: &[f32], at: usize| {
                let part = at * second..(at + 1) * second;
                let level = (level(&x[part.clone()]) - level(&goes_on[part.clone()])).abs();
                [level, apart(&x[part.clone()], &goes_on[part])]
            };
            let [handed, anew] = [&out, &anew].map(|x| [away(x, 0), away(x, 1)]);
            println!("{from} to {to}: level and tone {handed:.1?}, anew {anew:.1?} dB");
            assert!(handed[0][0] < 2.0 && handed[0][1] < 0.6 * anew[0][1]);
            assert!(handed[1][0] < 1.0 && handed[1][1] < 1.2);
        }
        // Another rate, another meaning.
        let config = Config::new(48_000).voice_enhancement(true);
        let mut other = Denoiser::new(config).unwrap();
        let before = format!("{other:?}");
        other.set_voice(&first.voice());
        assert_eq!(format!("{other:?}"), before);
    }
}

/// In the next call somebody else speaks, much quieter.
#[test]
fn the_voice_of_an_earlier_call_may_be_another_one() {
    let second = RATE as usize;
    let mut first = Denoiser::new(better(Model::Neural)).unwrap();
    let mut out = vec![0.0; 160];
    for frame in talk(20, -16.0).as_chunks::<160>().0 {
        first.process_frame(frame, &mut out);
    }
    let mut next = Denoiser::new(better(Model::Neural)).unwrap();
    next.set_voice(&first.voice().for_later());
    let mut heard = Vec::new();
    for frame in talk(10, -36.0).as_chunks::<160>().0 {
        next.process_frame(frame, &mut out);
        heard.extend_from_slice(&out);
    }
    let heard = level(&heard[7 * second..]);
    println!("{heard:.1} dB");
    assert!((heard + 20.0).abs() < 4.0, "{heard:.1} dB");
}

/// With the opening of a recording at hand, the first word is as loud as the
/// rest.
#[test]
fn priming_learns_the_voice_as_well() {
    let voice = talk(9, -36.0);
    let second = RATE as usize;
    let mut stream = StreamDenoiser::new(better(Model::Neural), Alignment::Aligned).unwrap();
    stream.prime(&voice[..4 * second]);
    let mut out = Vec::new();
    stream.process(&voice, &mut out);
    let heard = level(&out[..2 * second]);
    assert!((heard + 20.0).abs() < 4.0, "{heard:.1} dB");
}

#[test]
fn pieces_of_any_length_give_the_same() {
    let voice = talk(3, -30.0);
    let stereo: Vec<f32> = voice.iter().flat_map(|x| [*x, 0.3 * x]).collect();
    for model in Model::ALL {
        for alignment in [Alignment::Aligned, Alignment::Streaming] {
            let run = |pieces: usize| {
                let mut both = MultiChannelDenoiser::new(better(model), 2, alignment).unwrap();
                let mut one = StreamDenoiser::new(better(model), alignment).unwrap();
                let (mut two, mut mono) = (Vec::new(), Vec::new());
                stereo.chunks(2 * pieces).for_each(|p| {
                    both.process(p, &mut two);
                });
                voice.chunks(pieces).for_each(|p| {
                    one.process(p, &mut mono);
                });
                both.finish(&mut two);
                one.finish(&mut mono);
                assert_eq!(two.len(), 2 * mono.len());
                (two, mono)
            };
            let want = run(voice.len());
            for pieces in [37, 160, 1001] {
                assert!(run(pieces) == want, "{model}, pieces of {pieces}");
            }
        }
    }
}

/// Whoever sits on the left stays there: at any moment, all channels are made
/// louder by the same amount.
#[test]
fn channels_get_the_same_gains() {
    let left = talk(8, -30.0);
    let stereo: Vec<f32> = left.iter().flat_map(|x| [*x, 0.3 * x]).collect();
    let run = |on| {
        let config = Config::new(RATE).voice_enhancement(on);
        let mut both = MultiChannelDenoiser::new(config, 2, Alignment::Aligned).unwrap();
        let mut out = Vec::new();
        both.process(&stereo, &mut out);
        both.finish(&mut out);
        assert_eq!(out.len(), stereo.len());
        out
    };
    let (plain, out) = (run(false), run(true));
    let energy = |x: &[f32], channel: usize| {
        let samples = x.iter().skip(channel).step_by(2);
        samples.map(|x| x * x).sum::<f32>()
    };
    let mut compared = 0;
    for (before, after) in plain.chunks(1600).zip(out.chunks(1600)).skip(20) {
        let gains = [0, 1].map(|c| 10.0 * (energy(after, c) / energy(before, c)).log10());
        if energy(before, 0).min(energy(before, 1)) > 1e-3 {
            compared += 1;
            assert!((gains[0] - gains[1]).abs() < 0.3, "{gains:?} dB");
        }
    }
    assert!(compared > 20);
    assert!(energy(&out, 0) > 4.0 * energy(&plain, 0));
}

#[test]
fn processors_without_fast_instructions_do_the_same() {
    let voice = talk(6, -32.0);
    for model in Model::ALL {
        let mut fast = Denoiser::new(better(model)).unwrap();
        let mut slow = Denoiser::new(better(model)).unwrap();
        slow.force_portable();
        let (mut a, mut b) = (vec![0.0f32; 160], vec![0.0f32; 160]);
        let (mut error, mut sum) = (0.0, 0.0);
        for frame in voice.as_chunks::<160>().0 {
            fast.process_frame(frame, &mut a);
            slow.process_frame(frame, &mut b);
            error += a.iter().zip(&b).map(|(a, b)| (a - b).powi(2)).sum::<f32>();
            sum += a.iter().map(|a| a * a).sum::<f32>();
        }
        assert!(error < 1e-5 * sum, "{model}: {}", error / sum);
    }
}

/// What the loudspeaker leaves behind must not pass for this side's voice,
/// even if that is a quiet one, which is lifted.
#[test]
fn an_echo_is_not_lifted_like_the_voice() {
    let second = RATE as usize;
    let voice = talk(10, -36.0);
    let far = talk(22, -20.0);
    let delay = 800;
    for model in Model::ALL {
        let config = Config::new(RATE).model(model).echo_cancellation(true);
        let run = |on| {
            let mut denoiser = Denoiser::new(config.clone().voice_enhancement(on)).unwrap();
            let mut out = vec![0.0f32; far.len()];
            for (i, out) in out.as_chunks_mut::<160>().0.iter_mut().enumerate() {
                let at = i * 160;
                let played = |n: usize| if n < 10 * second { 0.0 } else { far[n] };
                let heard: Vec<f32> = (at..at + 160)
                    .map(|n| {
                        // The loudspeaker distorts, so some of it is left.
                        let echo = 0.3 * (3.0 * played(n.saturating_sub(delay))).tanh();
                        echo + voice.get(n).unwrap_or(&0.0)
                    })
                    .collect();
                let play: Vec<f32> = (at..at + 160).map(played).collect();
                denoiser.play(&play);
                denoiser.process_frame(&heard, out);
            }
            (rms(&out[5 * second..10 * second]), rms(&out[12 * second..]))
        };
        let (before, after) = (run(false), run(true));
        println!("{model}: voice and echo {before:.5?} -> {after:.5?}");
        assert!(after.0 > 2.0 * before.0, "{model}: {before:?} -> {after:?}");
        assert!(
            after.1 <= 1.1 * before.1 + 1e-6,
            "{model}: {before:?} -> {after:?}"
        );
    }
}
