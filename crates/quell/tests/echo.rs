//! Taking the echo of a loudspeaker out of the microphone.

use quell::synth::{rms, speech_like, white_noise, Rng};
use quell::{Alignment, Config, Denoiser, Model, MultiChannelDenoiser, StreamDenoiser};

fn db(ratio: f32) -> f32 {
    20.0 * ratio.max(1e-9).log10()
}

/// What a microphone hears of `played`: later by `delay` seconds, softer,
/// and with the reverberation of a small room.
fn through_a_room(played: &[f32], rate: u32, delay: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let len = (0.12 * rate as f32) as usize;
    let mut response: Vec<f32> = (0..len)
        .map(|i| 0.1 * rng.gaussian() * (-(i as f32) / (0.02 * rate as f32)).exp())
        .collect();
    response[0] = 0.8;
    // A response at 48 kHz spreads the same energy over more samples.
    let size = response.iter().map(|x| x * x).sum::<f32>().sqrt();
    let later = (delay * rate as f32) as usize;
    let mut heard = vec![0.0f32; played.len()];
    for (i, &x) in played.iter().enumerate().filter(|(_, x)| **x != 0.0) {
        for (h, r) in heard[(i + later).min(played.len())..]
            .iter_mut()
            .zip(&response)
        {
            *h += 0.4 * x * r / size;
        }
    }
    heard
}

fn sum(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| a + b).collect()
}

fn run(config: Config, played: &[f32], heard: &[f32]) -> Vec<f32> {
    let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    stream.play(played);
    stream.process(heard, &mut out);
    stream.finish(&mut out);
    assert_eq!(out.len(), heard.len());
    out
}

#[test]
fn an_echo_is_gone_after_a_few_seconds_at_any_rate() {
    for rate in [8_000, 16_000, 44_100, 48_000] {
        let second = rate as usize;
        let mut rng = Rng::new(5);
        let played = speech_like(&mut rng, rate, 6 * second);
        let noise = white_noise(&mut rng, played.len(), 1e-4);
        let echo = through_a_room(&played, rate, 0.12, 6);
        let heard = sum(&echo, &noise);
        for model in Model::ALL {
            let config = Config::new(rate).model(model).echo_cancellation(true);
            let out = run(config, &played, &heard);
            let end = 3 * second..;
            let reduction = db(rms(&heard[end.clone()]) / rms(&out[end]));
            assert!(
                reduction > 30.0,
                "{model}, {rate} Hz: the echo is only {reduction:.1} dB softer"
            );
        }
    }
}

#[test]
fn somebody_talking_over_an_echo_is_heard() {
    let rate = 16_000;
    let second = rate as usize;
    let mut rng = Rng::new(50);
    let played = speech_like(&mut rng, rate, 8 * second);
    let mut near = speech_like(&mut rng, rate, 8 * second);
    near[..4 * second].fill(0.0);
    let echo = through_a_room(&played, rate, 0.05, 7);
    let heard = sum(&echo, &near);
    let config = Config::new(rate).model(Model::Statistical);
    let out = run(config.echo_cancellation(true), &played, &heard);
    let error = |x: &[f32]| {
        let part = 4 * second..;
        let wrong: Vec<f32> = x[part.clone()]
            .iter()
            .zip(&near[part.clone()])
            .map(|(a, b)| a - b)
            .collect();
        db(rms(&near[part]) / rms(&wrong))
    };
    let (before, after) = (error(&heard), error(&out));
    assert!(
        after > before + 6.0,
        "the talker is {before:.1} dB above the echo before and {after:.1} dB above the errors after"
    );
}

#[test]
fn without_a_loudspeaker_nothing_changes() {
    for rate in [16_000, 48_000] {
        let mut rng = Rng::new(9);
        let speech = speech_like(&mut rng, rate, 2 * rate as usize);
        let heard = sum(&speech, &white_noise(&mut rng, speech.len(), 0.01));
        for model in Model::ALL {
            let config = Config::new(rate).model(model);
            let plain = run(config.clone(), &[], &heard);
            assert!(
                run(config.clone(), &speech, &heard) == plain,
                "{model}: nobody asked for it"
            );
            let on = config.echo_cancellation(true);
            let alone = run(on.clone(), &[], &heard);
            let silence = vec![0.0; heard.len()];
            assert!(run(on, &silence, &heard) == alone, "{model}: it was silent");
            // The neural model has another network for calls with an echo.
            assert!(
                model == Model::Neural || alone == plain,
                "{model}: nothing was said about it"
            );
        }
    }
}

#[test]
fn headphones_cost_the_talker_little() {
    // Not made up: the network has learned what a voice sounds like.
    let sentence = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/typing_clean.wav");
    let (spec, sentence) = quell::wav::read_file(sentence).unwrap();
    let near: Vec<f32> = [&sentence[..]; 4].concat();
    let mut played: Vec<f32> = near.iter().rev().copied().collect();
    played.rotate_left(spec.sample_rate as usize / 2);
    for model in Model::ALL {
        let config = Config::new(spec.sample_rate)
            .model(model)
            .echo_cancellation(true);
        let alone = run(config.clone(), &[], &near);
        let out = run(config, &played, &near);
        let end = near.len() / 2..;
        let change = db(rms(&out[end.clone()]) / rms(&alone[end]));
        assert!(
            change.abs() < 1.0,
            "{model}: the talker changed by {change:.1} dB"
        );
    }
}

#[test]
fn the_pieces_a_signal_comes_in_do_not_matter() {
    let rate = 16_000;
    let mut rng = Rng::new(31);
    let played = speech_like(&mut rng, rate, 2 * rate as usize);
    let heard = through_a_room(&played, rate, 0.08, 32);
    let config = Config::new(rate).echo_cancellation(true);
    let whole = run(config.clone(), &played, &heard);
    for size in [1usize, 77, 160, 333, 1024] {
        let mut stream = StreamDenoiser::new(config.clone(), Alignment::Aligned).unwrap();
        let mut out = Vec::new();
        for (p, h) in played.chunks(size).zip(heard.chunks(size)) {
            stream.play(p);
            stream.process(h, &mut out);
        }
        stream.finish(&mut out);
        assert!(out == whole, "pieces of {size}");
    }
}

#[test]
fn a_reference_that_comes_a_little_late_still_works() {
    let rate = 16_000;
    let mut rng = Rng::new(41);
    let played = speech_like(&mut rng, rate, 6 * rate as usize);
    let heard = through_a_room(&played, rate, 0.05, 42);
    let config = Config::new(rate).echo_cancellation(true);
    let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    for (p, h) in played.chunks(128).zip(heard.chunks(128)) {
        // The wrong way round.
        stream.process(h, &mut out);
        stream.play(p);
    }
    stream.finish(&mut out);
    let end = 3 * rate as usize..;
    let reduction = db(rms(&heard[end.clone()]) / rms(&out[end]));
    assert!(
        reduction > 30.0,
        "the echo is only {reduction:.1} dB softer"
    );
}

#[test]
fn an_echo_that_comes_first_is_recognized_and_can_be_put_right() {
    // Milliseconds that the echo comes before the loudspeaker signal or after
    // it, and frames by which the microphone has to be held back.
    for (rate, before, after, frames) in [
        (16_000, 0, 12, 0),
        (16_000, 3, 0, 1),
        (48_000, 17, 0, 2),
        (16_000, 24, 0, 3),
        (48_000, 38, 0, 4),
    ] {
        let (frame, ms) = (rate as usize / 100, rate as usize / 1000);
        let played = speech_like(&mut Rng::new(5), rate, 10 * rate as usize);
        let later = |by: usize| [&vec![0.0; by * ms], &played[..played.len() - by * ms]].concat();
        let mut heard = white_noise(&mut Rng::new(6), played.len(), 1e-4);
        for ((heard, straight), back) in heard.iter_mut().zip(later(after)).zip(later(after + 7)) {
            *heard += 0.3 * straight - 0.15 * back;
        }
        let told = later(before);
        for model in Model::ALL {
            let config = Config::new(rate).model(model).echo_cancellation(true);
            let mut denoiser = Denoiser::new(config).unwrap();
            let (mut held, mut first) = (0, None);
            let mut left = Vec::new();
            for i in 0..played.len() / frame {
                denoiser.play(&told[i * frame..][..frame]);
                let mut block = vec![0.0; frame];
                if i >= held {
                    block.copy_from_slice(&heard[(i - held) * frame..][..frame]);
                }
                let ahead = denoiser.process_frame_in_place(&mut block).echo_ahead;
                if ahead > 0 {
                    held += ahead;
                    first.get_or_insert(i);
                }
                left.extend(block);
            }
            let end = 5 * rate as usize..;
            let reduction = db(rms(&heard[end.clone()]) / rms(&left[end]));
            // One more does no harm, and the pitch of a voice is misleading.
            let most = if frames > 0 { frames + 1 } else { 0 };
            assert!(
                (frames..=most).contains(&held),
                "{model}, {before} ms: held back by {held} frames"
            );
            assert!(
                first < Some(150),
                "{model}: told only after {first:?} frames"
            );
            let least = if model == Model::Neural { 40.0 } else { 15.0 };
            assert!(
                reduction > least,
                "{model}, {before} ms: the echo is only {reduction:.1} dB softer"
            );
        }
    }
}

/// Two recordings seldom begin at quite the same moment.
#[test]
fn two_voices_are_not_taken_for_an_echo_that_comes_first() {
    // Pairs that are alike for a moment, with headphones between them.
    let rate = 16_000;
    let count = 20 * rate as usize;
    for seed in [1, 8, 18, 41, 44, 49, 53] {
        let played = speech_like(&mut Rng::new(2 * seed), rate, count);
        let near = speech_like(&mut Rng::new(2 * seed + 1), rate, count);
        let heard = sum(&near, &white_noise(&mut Rng::new(3), count, 1e-4));
        let config = Config::new(rate).model(Model::Statistical);
        let mut denoiser = Denoiser::new(config.echo_cancellation(true)).unwrap();
        let mut out = vec![0.0; denoiser.frame_size()];
        let blocks = heard.chunks_exact(out.len()).zip(played.chunks(out.len()));
        for (i, (heard, played)) in blocks.enumerate() {
            denoiser.play(played);
            let ahead = denoiser.process_frame(heard, &mut out).echo_ahead;
            assert_eq!(ahead, 0, "voices {seed} after {i} frames");
        }
    }
}

#[test]
fn in_a_recording_the_echo_may_come_first() {
    let rate = 16_000;
    let second = rate as usize;
    let sound = speech_like(&mut Rng::new(161), rate, 6 * second);
    let later = |x: &[f32], ms: usize| [&vec![0.0; 16 * ms], &x[..x.len() - 16 * ms]].concat();
    for (before, after) in [(190, 0), (45, 0), (0, 0), (0, 990)] {
        let played = later(&sound, before);
        let noise = white_noise(&mut Rng::new(162), sound.len(), 1e-4);
        let echo = later(&through_a_room(&sound, rate, 0.0, 163), after);
        let heard = sum(&echo, &noise);
        for model in Model::ALL {
            let config = Config::new(rate).model(model).echo_cancellation(true);
            let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
            let opening = 3 * second;
            stream.play(&played[..opening]);
            stream.prime(&heard[..opening]);
            let mut out = Vec::new();
            for (played, heard) in played.chunks(1000).zip(heard.chunks(1000)) {
                stream.play(played);
                stream.process(heard, &mut out);
                assert_eq!(stream.echo_ahead(), 0);
            }
            stream.finish(&mut out);
            assert_eq!(out.len(), heard.len());
            // The way of the echo is known from the opening.
            let least = if model == Model::Neural { 40.0 } else { 20.0 };
            // The recording of the loudspeaker lacks the end of the sound.
            for part in [0..3 * second, 3 * second..6 * second - 16 * before] {
                let reduction = db(rms(&heard[part.clone()]) / rms(&out[part]));
                assert!(
                    reduction > least,
                    "{model}, {before} ms before, {after} ms after: {reduction:.1} dB softer"
                );
            }
        }
    }
}

/// Whoever records what the loudspeaker plays may get it too late.
#[test]
fn a_stream_tells_when_the_echo_comes_first() {
    let rate = 16_000;
    let sound = speech_like(&mut Rng::new(171), rate, 3 * rate as usize);
    let echo = through_a_room(&sound, rate, 0.0, 172);
    let config = Config::new(rate).echo_cancellation(true);
    let mut stream = StreamDenoiser::new(config, Alignment::Streaming).unwrap();
    let (mut out, mut told) = (Vec::new(), Vec::new());
    // Of the loudspeaker everything comes 25 ms late.
    stream.play(&[0.0; 400]);
    for (played, heard) in sound.chunks(500).zip(echo.chunks(500)) {
        stream.play(played);
        stream.process(heard, &mut out);
        if stream.echo_ahead() > 0 {
            told.push(stream.echo_ahead());
        }
    }
    // As nobody does anything about it, it is said again and again.
    assert!(
        !told.is_empty() && told.iter().all(|frames| [3, 4].contains(frames)),
        "told to wait for {told:?} frames"
    );
}

/// A program that is muted may stop recording, and an input may lose blocks.
#[test]
fn a_microphone_that_missed_something_is_caught_up_with() {
    let rate = 16_000;
    let block = rate as usize / 100;
    let sound = speech_like(&mut Rng::new(181), rate, 14 * rate as usize);
    let echo = through_a_room(&sound, rate, 0.05, 182);
    let missed: [fn(usize) -> bool; 2] = [
        |i| (300..380).contains(&i),
        |i| i % 60 == 0 && (300..700).contains(&i),
    ];
    for missed in missed {
        let config = Config::new(rate).echo_cancellation(true);
        let mut stream = StreamDenoiser::new(config, Alignment::Streaming).unwrap();
        let (mut before, mut out) = (Vec::new(), Vec::new());
        for (i, (played, heard)) in sound.chunks(block).zip(echo.chunks(block)).enumerate() {
            stream.play(played);
            if !missed(i) {
                stream.process(heard, &mut out);
                before.extend_from_slice(heard);
            }
        }
        let end = before.len() - 4 * rate as usize;
        let reduction = db(rms(&before[end..]) / rms(&out[end..]));
        assert!(reduction > 30.0, "only {reduction:.1} dB softer");
    }
}

/// What a telephone sends holds nothing above 3.4 kHz, and a filter that
/// hears nothing there for minutes must not make something up.
#[test]
fn a_voice_from_a_telephone_does_no_harm_in_the_long_run() {
    let rate = 48_000;
    let second = rate as usize;
    // Six times as many samples as at 8 kHz, with nothing new between them.
    let slow = speech_like(&mut Rng::new(191), 8000, 20 * 8000);
    let sinc = |x: f32| match x.abs() < 1e-6 {
        true => 1.0,
        false => (std::f32::consts::PI * x).sin() / (std::f32::consts::PI * x),
    };
    let taps: Vec<f32> = (-192..=192)
        .map(|k| k as f32 / 6.0)
        .map(|x| 0.85 * sinc(0.85 * x) * (0.5 + 0.5 * (std::f32::consts::PI * x / 32.0).cos()))
        .collect();
    let played: Vec<f32> = (0..20 * second)
        .map(|i| {
            let first = (6 - i % 6) % 6;
            let tap = |k: usize| taps[k] * slow[((i + k) / 6 + slow.len() - 32) % slow.len()];
            (first..taps.len()).step_by(6).map(tap).sum()
        })
        .collect();
    let echo = through_a_room(&played, rate, 0.06, 192);
    for model in Model::ALL {
        let config = Config::new(rate).model(model).echo_cancellation(true);
        let mut denoiser = Denoiser::new(config).unwrap();
        // Three and five minutes.
        let rounds = if model == Model::Neural { 9 } else { 15 };
        for round in 0..rounds {
            let mut left = echo.clone();
            for (played, left) in played.chunks(480).zip(left.chunks_mut(480)) {
                denoiser.play(played);
                denoiser.process_frame_in_place(left);
            }
            let reduction = db(rms(&echo) / rms(&left));
            assert!(
                round == 0 || reduction > 20.0,
                "{model}, round {round}: only {reduction:.1} dB softer"
            );
        }
    }
}

#[test]
fn sixteen_bit_and_float_paths_agree() {
    let rate = 16_000;
    let mut rng = Rng::new(61);
    let played = speech_like(&mut rng, rate, 3 * rate as usize);
    let heard = through_a_room(&played, rate, 0.1, 62);
    let to_pcm =
        |x: &[f32]| -> Vec<i16> { x.iter().map(|&x| quell::pcm::sample_to_i16(x)).collect() };
    let to_float = |x: &[i16]| {
        let mut out = vec![0.0; x.len()];
        quell::pcm::i16_to_f32(x, &mut out);
        out
    };
    let (played, heard) = (to_pcm(&played), to_pcm(&heard));
    let config = Config::new(rate).echo_cancellation(true);
    let mut wide = Denoiser::new(config.clone()).unwrap();
    let mut narrow = Denoiser::new(config.clone()).unwrap();
    let mut stream = StreamDenoiser::new(config, Alignment::Streaming).unwrap();
    let mut streamed = Vec::new();
    for (p, h) in played
        .as_chunks::<160>()
        .0
        .iter()
        .zip(heard.as_chunks::<160>().0)
    {
        let (mut a, mut b) = ([0.0f32; 160], [0i16; 160]);
        wide.play(&to_float(p));
        wide.process_frame(&to_float(h), &mut a);
        narrow.play_i16(p);
        narrow.process_frame_i16(h, &mut b);
        assert_eq!(to_pcm(&a), b);
        streamed.clear();
        stream.play_i16(p);
        stream.process_i16(h, &mut streamed);
        assert_eq!(streamed, b);
    }
}

#[test]
fn portable_and_simd_paths_agree() {
    let rate = 16_000;
    let mut rng = Rng::new(71);
    let played = speech_like(&mut rng, rate, 4 * rate as usize);
    let near = speech_like(&mut rng, rate, played.len());
    let heard = sum(&through_a_room(&played, rate, 0.1, 72), &near);
    let config = Config::new(rate)
        .model(Model::Statistical)
        .echo_cancellation(true);
    let mut fast = Denoiser::new(config.clone()).unwrap();
    let mut slow = Denoiser::new(config).unwrap();
    slow.force_portable();
    let (mut a, mut b) = ([0.0f32; 160], [0.0f32; 160]);
    for (p, h) in played
        .as_chunks::<160>()
        .0
        .iter()
        .zip(heard.as_chunks::<160>().0)
    {
        fast.play(p);
        fast.process_frame(h, &mut a);
        slow.play(p);
        slow.process_frame(h, &mut b);
        // Fused and separate arithmetic round differently, and a filter
        // that learns carries that on.
        for (a, b) in a.iter().zip(&b) {
            assert!((a - b).abs() < 1e-3, "{a} and {b}");
        }
    }
}

#[test]
fn a_microphone_that_is_turned_off_stays_silent_and_nothing_is_forgotten() {
    let rate = 16_000;
    let second = rate as usize;
    let mut rng = Rng::new(81);
    let played = speech_like(&mut rng, rate, 9 * second);
    let mut heard = through_a_room(&played, rate, 0.1, 82);
    let off = 4 * second..7 * second;
    heard[off.clone()].fill(0.0);
    let config = Config::new(rate)
        .model(Model::Statistical)
        .echo_cancellation(true);
    let out = run(config, &played, &heard);
    let quiet = off.start + 400..off.end - 400;
    assert!(out[quiet].iter().all(|x| x.abs() < 1e-5), "it is off");
    let again = off.end + 800..off.end + second;
    let reduction = db(rms(&heard[again.clone()]) / rms(&out[again]));
    assert!(
        reduction > 25.0,
        "the echo came back, only {reduction:.1} dB softer"
    );
}

#[test]
fn priming_learns_the_way_of_the_echo() {
    let rate = 16_000;
    let second = rate as usize;
    let mut rng = Rng::new(91);
    let played = speech_like(&mut rng, rate, 4 * second);
    let heard = through_a_room(&played, rate, 0.1, 92);
    let config = Config::new(rate)
        .model(Model::Statistical)
        .echo_cancellation(true);
    let cold = run(config.clone(), &played, &heard);
    let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    stream.play(&played);
    stream.prime(&heard);
    let mut warm = Vec::new();
    stream.play(&played);
    stream.process(&heard, &mut warm);
    stream.finish(&mut warm);
    let start = ..second;
    let better = db(rms(&cold[start]) / rms(&warm[start]));
    assert!(
        better > 6.0,
        "the first second is only {better:.1} dB quieter"
    );
}

#[test]
fn reset_forgets_the_echo() {
    let rate = 16_000;
    let mut rng = Rng::new(101);
    let played = speech_like(&mut rng, rate, 2 * rate as usize);
    let heard = through_a_room(&played, rate, 0.1, 102);
    for model in Model::ALL {
        // The limit makes the neural model let the background through.
        let config = Config::new(rate).model(model).attenuation_limit_db(12.0);
        let mut d = Denoiser::new(config.echo_cancellation(true)).unwrap();
        let mut run = || {
            let mut out = vec![0.0f32; heard.len()];
            let frames = played
                .as_chunks::<160>()
                .0
                .iter()
                .zip(heard.as_chunks::<160>().0);
            for ((p, h), o) in frames.zip(out.as_chunks_mut::<160>().0) {
                d.play(p);
                d.process_frame(h, o);
            }
            d.reset();
            out
        };
        assert!(run() == run(), "{model}: something was left over");
    }
}

#[test]
fn an_attenuation_limit_does_not_bring_the_echo_back() {
    let rate = 48_000;
    let second = rate as usize;
    let mut rng = Rng::new(111);
    let played = speech_like(&mut rng, rate, 6 * second);
    let heard = through_a_room(&played, rate, 0.1, 112);
    for model in Model::ALL {
        let config = Config::new(rate).model(model).attenuation_limit_db(6.0);
        let out = run(config.echo_cancellation(true), &played, &heard);
        let end = 3 * second..;
        let reduction = db(rms(&heard[end.clone()]) / rms(&out[end]));
        assert!(reduction > 25.0, "{model}: only {reduction:.1} dB softer");
    }
}

#[test]
fn every_channel_of_the_microphone_is_freed_of_the_echo() {
    let rate = 16_000;
    let second = rate as usize;
    let mut rng = Rng::new(121);
    let played = speech_like(&mut rng, rate, 6 * second);
    let left = through_a_room(&played, rate, 0.05, 122);
    let right = through_a_room(&played, rate, 0.15, 123);
    let heard: Vec<f32> = left
        .iter()
        .zip(&right)
        .flat_map(|(l, r)| [*l, *r])
        .collect();
    let config = Config::new(rate).echo_cancellation(true);
    let mut both = MultiChannelDenoiser::new(config, 2, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    both.play(&played);
    both.process(&heard, &mut out);
    both.finish(&mut out);
    for (channel, before) in [left, right].iter().enumerate() {
        let after: Vec<f32> = out.iter().skip(channel).step_by(2).copied().collect();
        let end = 3 * second..;
        let reduction = db(rms(&before[end.clone()]) / rms(&after[end]));
        assert!(
            reduction > 30.0,
            "channel {channel}: only {reduction:.1} dB softer"
        );
    }
}

/// A steady tone says next to nothing about a room, so whoever learns from it
/// for minutes is free to learn nonsense.
#[test]
fn steady_tones_do_not_lead_the_filters_astray() {
    let rate = 16_000;
    let second = rate as usize;
    // Concert pitch without a pause, and the engaged tone of a telephone.
    for (tones, on, minutes) in [(vec![440.0], 100, 6), (vec![480.0, 620.0], 50, 3)] {
        let mut rng = Rng::new(151);
        // One second after the other is the same.
        let sample = |i: usize| -> f32 {
            let tone = |hz: &f32| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin();
            0.05 * tones.iter().map(tone).sum::<f32>()
        };
        let tone: Vec<f32> = (0..3 * second)
            .map(|i| sample(i % second) * ((i / 160) % 100 < on) as u8 as f32)
            .collect();
        let echo = through_a_room(&tone, rate, 0.09, 152);
        let (tone, echo) = (&tone[2 * second..], &echo[2 * second..]);
        let mut denoiser = Denoiser::new(
            Config::new(rate)
                .model(Model::Statistical)
                .echo_cancellation(true),
        )
        .unwrap();
        let mut hear = |played: &[f32], echo: &[f32]| {
            let mut heard = sum(echo, &white_noise(&mut rng, 160, 3e-4));
            let before = rms(&heard).powi(2);
            denoiser.play(played);
            denoiser.process_frame_in_place(&mut heard);
            (before, rms(&heard).powi(2))
        };
        for minute in 0..minutes {
            let (mut before, mut after) = (0.0, 0.0);
            for _ in 0..60 {
                for (played, echo) in tone.chunks(160).zip(echo.chunks(160)) {
                    let (heard, left) = hear(played, echo);
                    before += heard;
                    after += left;
                }
            }
            let reduction = db((before / after).sqrt());
            assert!(
                reduction > 6.0,
                "{tones:?} Hz, minute {minute}: {reduction:.1} dB softer"
            );
        }
        // Afterwards somebody speaks.
        let voice = speech_like(&mut Rng::new(153), rate, 6 * second);
        let echo = through_a_room(&voice, rate, 0.09, 152);
        let (mut before, mut after) = (0.0, 0.0);
        for (i, (played, echo)) in voice.chunks(160).zip(echo.chunks(160)).enumerate() {
            let (heard, left) = hear(played, echo);
            if i > 300 {
                before += heard;
                after += left;
            }
        }
        let reduction = db((before / after).sqrt());
        assert!(
            reduction > 20.0,
            "a voice after {tones:?} Hz is only {reduction:.1} dB softer"
        );
    }
}

#[test]
fn hostile_input_does_no_lasting_harm() {
    let rate = 16_000;
    let mut rng = Rng::new(131);
    let played = speech_like(&mut rng, rate, 6 * rate as usize);
    let heard = through_a_room(&played, rate, 0.1, 132);
    let bad = [f32::NAN, f32::INFINITY, -f32::INFINITY, 1e30, -1e30, 1e-40];
    for model in Model::ALL {
        let config = Config::new(rate).model(model).echo_cancellation(true);
        let mut d = Denoiser::new(config).unwrap();
        let mut out = [0.0f32; 160];
        for _ in 0..30 {
            let mut noise = || -> Vec<f32> {
                (0..160)
                    .map(|_| bad[rng.next_u32() as usize % bad.len()])
                    .collect()
            };
            d.play(&noise());
            d.process_frame(&noise(), &mut out);
            assert!(out.iter().all(|x| x.is_finite()));
        }
        let (mut before, mut after) = (0.0f32, 0.0f32);
        let frames = played
            .as_chunks::<160>()
            .0
            .iter()
            .zip(heard.as_chunks::<160>().0);
        for (i, (p, h)) in frames.enumerate() {
            d.play(p);
            d.process_frame(h, &mut out);
            if i > 400 {
                before += rms(h).powi(2);
                after += rms(&out).powi(2);
            }
        }
        let reduction = db((before / after).sqrt());
        assert!(reduction > 20.0, "{model}: only {reduction:.1} dB softer");
    }
}
