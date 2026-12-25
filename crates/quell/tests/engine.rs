//! End-to-end behaviour of the suppressor.

use quell::synth::{mix_at_snr, pink_noise, rms, snr_db, speech_like, white_noise, Rng};
use quell::{wav, Alignment, Config, Denoiser, Model, MultiChannelDenoiser, StreamDenoiser};

fn denoise(rate: u32, config: Config, noisy: &[f32]) -> Vec<f32> {
    assert_eq!(config.sample_rate, rate);
    let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    stream.process(noisy, &mut out);
    stream.finish(&mut out);
    assert_eq!(out.len(), noisy.len());
    out
}

fn statistical(rate: u32) -> Config {
    Config::new(rate).model(Model::Statistical)
}

/// Run a test with every model.
fn with_each_model(rate: u32, test: impl Fn(Config)) {
    for model in Model::ALL {
        println!("{model}, {rate} Hz");
        test(Config::new(rate).model(model));
    }
}

#[test]
fn removes_stationary_noise_and_keeps_speech() {
    for &(rate, snr_in) in &[
        (16_000u32, 5.0f32),
        (16_000, 15.0),
        (48_000, 10.0),
        (8_000, 10.0),
    ] {
        let mut rng = Rng::new(42);
        let len = rate as usize * 8;
        let speech = speech_like(&mut rng, rate, len);
        let noise = pink_noise(&mut rng, len, 0.1);
        let noisy = mix_at_snr(&speech, &noise, snr_in);
        let out = denoise(rate, statistical(rate), &noisy);

        // Skip the first second while the noise estimate settles.
        let skip = rate as usize;
        let before = snr_db(&speech[skip..], &noisy[skip..]);
        let after = snr_db(&speech[skip..], &out[skip..]);
        assert!(
            after > before + 4.0,
            "{rate} Hz at {snr_in} dB: SNR {before:.1} -> {after:.1} dB"
        );
    }
}

/// By how many dB `after` is quieter than `before` where `speech` pauses.
fn quieter_in_pauses(speech: &[f32], before: &[f32], after: &[f32]) -> f32 {
    let peak = speech.chunks(320).map(rms).fold(0.0, f32::max);
    let (mut sum_before, mut sum_after) = (0.0, 0.0);
    for ((s, b), a) in speech
        .chunks(320)
        .zip(before.chunks(320))
        .zip(after.chunks(320))
    {
        if rms(s) < 0.01 * peak {
            sum_before += rms(b).powi(2);
            sum_after += rms(a).powi(2);
        }
    }
    10.0 * (sum_before / sum_after).log10()
}

/// Real recordings: a sentence with typing over it. Typing changes as fast
/// as speech, so only the network can tell them apart. It has to do so at the
/// start of a call and also after it has listened to something else.
#[test]
fn the_network_removes_typing_from_a_sentence() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");
    let (spec, noisy) = wav::read_file(format!("{folder}/typing_noisy.wav")).unwrap();
    let (_, clean) = wav::read_file(format!("{folder}/typing_clean.wav")).unwrap();
    let rate = spec.sample_rate;
    let mut rng = Rng::new(17);
    let minute = rate as usize * 60;
    let (speech, hiss) = (
        speech_like(&mut rng, rate, minute),
        pink_noise(&mut rng, minute, 0.1),
    );
    let mut call = noisy.clone();
    call.extend(mix_at_snr(&speech, &hiss, 5.0));
    let late = call.len();
    call.extend(&noisy);
    let out = denoise(rate, Config::new(rate), &call);
    for (when, out) in [("at once", &out[..noisy.len()]), ("later", &out[late..])] {
        let (before, after) = (snr_db(&clean, &noisy), snr_db(&clean, out));
        let quieter = quieter_in_pauses(&clean, &noisy, out);
        println!("{when}: SNR {before:.1} -> {after:.1} dB, pauses {quieter:.1} dB quieter");
        // How exactly the voice under the typing comes back differs from sentence
        // to sentence and from training to training, by some 3 dB in this one.
        // Without the network it gains 1 dB, and the pauses 2 dB. They tell
        // whether the typing is gone.
        assert!(
            after > before + 7.5,
            "{when}: SNR {before:.1} -> {after:.1} dB"
        );
        assert!(
            quieter > 32.0,
            "{when}: pauses only {quieter:.1} dB quieter"
        );
    }
}

/// On a telephone line on which nobody talks the last bit flickers, or stays
/// at the smallest value that the code has, and a quiet room hisses a little.
/// Whoever says something then is not to be taken for a sudden noise, because it
/// is so much louder than before.
#[test]
fn an_idle_line_does_not_make_the_next_words_quiet() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/typing_clean.wav");
    let (spec, sentence) = wav::read_file(file).unwrap();
    let rate = spec.sample_rate;
    let mut rng = Rng::new(23);
    let bit = 1.0 / 32768.0;
    let flicker: Vec<f32> = (0..rate * 10)
        .map(|_| (rng.range(-1.5, 1.5)).round() * bit)
        .collect();
    let hiss = white_noise(&mut rng, rate as usize * 10, 0.0005);
    for (what, idle) in [
        ("flicker", flicker),
        ("a constant", vec![8.0 * bit; rate as usize * 10]),
        ("a quiet room", hiss),
    ] {
        let mut call = sentence.clone();
        call.extend(idle);
        let again = call.len();
        call.extend(&sentence);
        let out = denoise(rate, Config::new(rate), &call);
        let loud = sentence.iter().position(|x| x.abs() > 0.05).unwrap();
        let words = loud..loud + rate as usize / 2;
        let change = rms(&out[again..][words.clone()]) / rms(&sentence[words]);
        let change = 20.0 * change.log10();
        println!("after {what}: {change:.1} dB");
        assert!(change > -2.0, "after {what}: {change:.1} dB");
    }
}

#[test]
fn noise_alone_is_attenuated_by_the_configured_amount() {
    let rate = 16_000;
    let mut rng = Rng::new(7);
    let noise = white_noise(&mut rng, rate as usize * 5, 0.05);
    // The limit is a hard bound; how close the average gets to it depends on
    // how often a loud noise frame is briefly mistaken for speech.
    for (limit, at_least) in [(6.0f32, 5.5f32), (12.0, 11.0), (24.0, 21.0), (36.0, 27.0)] {
        let out = denoise(rate, statistical(rate).attenuation_limit_db(limit), &noise);
        let skip = rate as usize * 2;
        let reduction = 20.0 * (rms(&noise[skip..]) / rms(&out[skip..])).log10();
        assert!(
            reduction >= at_least && reduction <= limit + 0.2,
            "limit {limit} dB gave {reduction:.1} dB of reduction"
        );
    }
}

#[test]
fn zero_attenuation_is_transparent() {
    let rate = 16_000;
    let mut rng = Rng::new(9);
    let x = white_noise(&mut rng, rate as usize, 0.1);
    with_each_model(rate, |config| {
        let config = config.attenuation_limit_db(0.0).high_pass(false);
        let out = denoise(rate, config, &x);
        for (i, (a, b)) in x.iter().zip(out.iter()).enumerate() {
            assert!((a - b).abs() < 1e-4, "sample {i}: {a} vs {b}");
        }
    });
}

#[test]
fn clean_speech_passes_almost_unchanged() {
    let rate = 16_000;
    let mut rng = Rng::new(3);
    let len = rate as usize * 6;
    let speech = speech_like(&mut rng, rate, len);
    // A very quiet noise floor, as in a good recording.
    let noise = white_noise(&mut rng, len, 1.0);
    let noisy = mix_at_snr(&speech, &noise, 50.0);
    let out = denoise(rate, statistical(rate), &noisy);
    let skip = rate as usize;
    let fidelity = snr_db(&speech[skip..], &out[skip..]);
    assert!(fidelity > 20.0, "clean speech distorted: {fidelity:.1} dB");
}

#[test]
fn chunking_does_not_change_the_result() {
    let rate = 44_100;
    let mut rng = Rng::new(5);
    let len = rate as usize * 2 + 123;
    let speech = speech_like(&mut rng, rate, len);
    let noise = white_noise(&mut rng, len, 0.02);
    let noisy = mix_at_snr(&speech, &noise, 10.0);
    with_each_model(rate, |config| {
        let mut rng = Rng::new(6);
        let reference = denoise(rate, config.clone(), &noisy);
        let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
        let mut out = Vec::new();
        let mut rest = &noisy[..];
        while !rest.is_empty() {
            let n = (1 + rng.next_u32() as usize % 1500).min(rest.len());
            stream.process(&rest[..n], &mut out);
            rest = &rest[n..];
        }
        stream.finish(&mut out);
        assert_eq!(out, reference);
    });
}

#[test]
fn streaming_alignment_delays_the_audio_and_keeps_the_tail() {
    let rate = 16_000;
    let mut rng = Rng::new(15);
    let x = white_noise(&mut rng, 4000 + 37, 0.1);
    for (model, frames) in [(Model::Neural, 2), (Model::Statistical, 1)] {
        let config = Config::new(rate).model(model);
        let config = config.attenuation_limit_db(0.0).high_pass(false);
        let mut stream = StreamDenoiser::new(config, Alignment::Streaming).unwrap();
        let hop = stream.frame_size();
        let delay = stream.denoiser().latency_samples();
        assert_eq!(delay, frames * hop, "{model}");
        assert_eq!(model.latency_frames(), frames);
        let mut out = Vec::new();
        let produced = stream.process(&x, &mut out);
        assert_eq!(produced, x.len() / hop * hop);
        stream.finish(&mut out);
        assert_eq!(out.len(), x.len() + delay);
        assert!(out[..delay].iter().all(|&v| v.abs() < 1e-6));
        for i in 0..x.len() {
            assert!((out[i + delay] - x[i]).abs() < 1e-4, "{model}, sample {i}");
        }
        // The stream object is reusable after finish().
        let mut again = Vec::new();
        stream.process(&x, &mut again);
        stream.finish(&mut again);
        assert_eq!(again, out);
    }
}

#[test]
fn sixteen_bit_and_float_paths_agree() {
    let rate = 16_000;
    let mut rng = Rng::new(21);
    let len = rate as usize * 2;
    let speech = speech_like(&mut rng, rate, len);
    let noise = white_noise(&mut rng, len, 0.02);
    let noisy = mix_at_snr(&speech, &noise, 10.0);
    let pcm: Vec<i16> = noisy
        .iter()
        .map(|&s| quell::pcm::sample_to_i16(s))
        .collect();
    let as_float: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();

    with_each_model(rate, |config| {
        let mut a = Denoiser::new(config.clone()).unwrap();
        let mut b = Denoiser::new(config.clone()).unwrap();
        let hop = a.frame_size();
        let mut out_i16 = vec![0i16; hop];
        let mut out_f32 = vec![0.0f32; hop];
        for (pi, fi) in pcm.chunks_exact(hop).zip(as_float.chunks_exact(hop)) {
            a.process_frame_i16(pi, &mut out_i16);
            b.process_frame(fi, &mut out_f32);
            for (x, y) in out_i16.iter().zip(out_f32.iter()) {
                assert_eq!(*x, quell::pcm::sample_to_i16(*y));
            }
        }

        let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
        let mut out = Vec::new();
        stream.process_i16(&pcm, &mut out);
        stream.finish_i16(&mut out);
        assert_eq!(out.len(), pcm.len());
    });
}

#[test]
fn in_place_matches_out_of_place() {
    let rate = 32_000;
    let mut rng = Rng::new(31);
    let x = white_noise(&mut rng, rate as usize, 0.1);
    let pcm: Vec<i16> = x.iter().map(|&v| quell::pcm::sample_to_i16(v)).collect();
    with_each_model(rate, |config| {
        let mut a = Denoiser::new(config.clone()).unwrap();
        let mut b = Denoiser::new(config.clone()).unwrap();
        let hop = a.frame_size();
        let mut out = vec![0.0f32; hop];
        for frame in x.chunks_exact(hop) {
            a.process_frame(frame, &mut out);
            let mut same = frame.to_vec();
            b.process_frame_in_place(&mut same);
            assert_eq!(out, same);
        }

        // And for 16-bit samples.
        let mut a = Denoiser::new(config.clone()).unwrap();
        let mut b = Denoiser::new(config).unwrap();
        let mut out = vec![0i16; hop];
        for frame in pcm.chunks_exact(hop) {
            a.process_frame_i16(frame, &mut out);
            let mut same = frame.to_vec();
            b.process_frame_i16_in_place(&mut same);
            assert_eq!(out, same);
        }
    });
}

#[test]
fn the_high_pass_can_be_switched_while_running() {
    let rate = 16_000;
    // The high-pass takes 16 dB off a constant offset, and nothing else off
    // this input.
    let x = vec![0.25f32; rate as usize];
    with_each_model(rate, |config| {
        let mut d = Denoiser::new(config.attenuation_limit_db(0.0)).unwrap();
        let hop = d.frame_size();
        let mut out = vec![0.0f32; hop];
        let level = |d: &mut Denoiser, out: &mut Vec<f32>| {
            for frame in x.chunks_exact(hop) {
                d.process_frame(frame, out);
            }
            out.iter().map(|v| v.abs()).fold(0.0f32, f32::max)
        };
        let filtered = level(&mut d, &mut out);
        assert!(filtered < 0.05, "most of the offset is removed: {filtered}");
        d.set_high_pass(false);
        let kept = level(&mut d, &mut out);
        assert!((kept - 0.25).abs() < 1e-3, "and kept without it: {kept}");
        assert!(!d.config().high_pass);
    });
}

#[test]
fn portable_and_simd_paths_produce_identical_audio() {
    let rate = 48_000;
    let mut rng = Rng::new(77);
    let len = rate as usize * 2;
    let speech = speech_like(&mut rng, rate, len);
    let noise = pink_noise(&mut rng, len, 0.03);
    let noisy = mix_at_snr(&speech, &noise, 8.0);
    let mut fast = Denoiser::new(statistical(rate)).unwrap();
    let mut slow = Denoiser::new(statistical(rate)).unwrap();
    slow.force_portable();
    let hop = fast.frame_size();
    let mut a = vec![0.0f32; hop];
    let mut b = vec![0.0f32; hop];
    for frame in noisy.chunks_exact(hop) {
        let ia = fast.process_frame(frame, &mut a);
        let ib = slow.process_frame(frame, &mut b);
        assert_eq!(a, b);
        assert_eq!(ia, ib);
    }
}

#[test]
fn reset_restores_the_initial_state() {
    // The part of a spectrum above 8 kHz has a state of its own.
    for rate in [16_000, 48_000] {
        let mut rng = Rng::new(13);
        let x = white_noise(&mut rng, rate as usize, 0.1);
        with_each_model(rate, |config| {
            let mut d = Denoiser::new(config).unwrap();
            let hop = d.frame_size();
            let run = |d: &mut Denoiser| {
                let mut out = vec![0.0f32; x.len()];
                for (i, o) in x.chunks_exact(hop).zip(out.chunks_exact_mut(hop)) {
                    d.process_frame(i, o);
                }
                out
            };
            let first = run(&mut d);
            assert!(run(&mut d) != first, "a stream remembers what it heard");
            d.reset();
            assert!(run(&mut d) == first, "something was left over");
        });
    }
}

#[test]
fn silence_and_hostile_input_are_handled() {
    with_each_model(16_000, survives_silence_and_hostile_input);
    with_each_model(48_000, survives_silence_and_hostile_input);
}

fn survives_silence_and_hostile_input(config: Config) {
    let mut d = Denoiser::new(config).unwrap();
    let hop = d.frame_size();
    let mut out = vec![1.0f32; hop];

    // Digital silence stays digital silence.
    for _ in 0..50 {
        let info = d.process_frame(&vec![0.0; hop], &mut out);
        assert!(out.iter().all(|&v| v == 0.0));
        assert_eq!(info.speech_probability, 0.0);
    }

    // NaN, infinity and absurd levels must not poison the state.
    let mut bad = vec![0.0f32; hop];
    bad[3] = f32::NAN;
    bad[10] = f32::INFINITY;
    bad[20] = -f32::INFINITY;
    bad[30] = 1e30;
    bad[40] = -1e30;
    d.process_frame(&bad, &mut out);
    let mut rng = Rng::new(1);
    for _ in 0..200 {
        let frame = white_noise(&mut rng, hop, 0.1);
        let info = d.process_frame(&frame, &mut out);
        assert!(out.iter().all(|v| v.is_finite()));
        assert!(info.speech_probability.is_finite());
    }
    let level = rms(&out);
    assert!(level > 1e-5 && level < 0.2, "output level {level}");

    // Full-scale square wave: output stays bounded.
    let loud: Vec<f32> = (0..hop)
        .map(|i| if i % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    for _ in 0..100 {
        d.process_frame(&loud, &mut out);
        assert!(out.iter().all(|v| v.abs() <= 1.5));
    }
}

#[test]
fn rejects_bad_configuration() {
    assert!(Denoiser::new(Config::new(22_050)).is_err());
    assert!(Denoiser::new(Config::new(16_000).attenuation_limit_db(-1.0)).is_err());
    assert!(Denoiser::new(Config::new(16_000).attenuation_limit_db(f32::NAN)).is_err());
    assert!(MultiChannelDenoiser::new(Config::new(16_000), 0, Alignment::Aligned).is_err());
    let mut d = Denoiser::new(Config::new(16_000)).unwrap();
    assert!(d.set_attenuation_limit_db(500.0).is_err());
    assert!(d.set_attenuation_limit_db(30.0).is_ok());
    assert_eq!(d.config().attenuation_limit_db, Some(30.0));
}

#[test]
fn channels_are_processed_independently() {
    let rate = 16_000;
    let mut rng = Rng::new(55);
    let len = rate as usize * 2;
    let left = mix_at_snr(
        &speech_like(&mut rng, rate, len),
        &white_noise(&mut rng, len, 0.02),
        10.0,
    );
    let right = white_noise(&mut rng, len, 0.05);
    let interleaved: Vec<f32> = left
        .iter()
        .zip(&right)
        .flat_map(|(&l, &r)| [l, r])
        .collect();

    with_each_model(rate, |config| {
        let stream = |alignment| MultiChannelDenoiser::new(config.clone(), 2, alignment).unwrap();
        let mut stereo = stream(Alignment::Aligned);
        let mut out = Vec::new();
        for chunk in interleaved.chunks(2 * 333) {
            stereo.process(chunk, &mut out);
        }
        stereo.finish(&mut out);
        assert_eq!(out.len(), interleaved.len());

        let want_left = denoise(rate, config.clone(), &left);
        let want_right = denoise(rate, config.clone(), &right);
        for (i, [l, r]) in out.as_chunks().0.iter().enumerate() {
            assert_eq!(*l, want_left[i]);
            assert_eq!(*r, want_right[i]);
        }

        // Pieces shorter than a frame, which often yield nothing, give the
        // same.
        for alignment in [Alignment::Aligned, Alignment::Streaming] {
            let mut whole = stream(alignment);
            let mut want = Vec::new();
            whole.process(&interleaved[..8000], &mut want);
            whole.finish(&mut want);
            let mut pieces = stream(alignment);
            let mut got = Vec::new();
            for chunk in interleaved[..8000].chunks(2 * 37) {
                pieces.process(chunk, &mut got);
                assert_eq!(got.len() % 2, 0);
            }
            pieces.finish(&mut got);
            assert_eq!(got, want);
        }
    });
}

/// A second of a harmonic "vowel" followed by nothing, in steady noise.
fn vowel_then_noise(rate: u32, seconds: usize) -> (Vec<f32>, Vec<f32>, usize) {
    let mut rng = Rng::new(5);
    let len = rate as usize * seconds;
    let vowel = rate as usize * 4 / 10;
    let mut clean = vec![0.0f32; len];
    for (i, s) in clean[..vowel].iter_mut().enumerate() {
        let t = i as f32 / rate as f32;
        *s = (1..=10)
            .map(|h| (std::f32::consts::TAU * 150.0 * h as f32 * t).sin() / h as f32)
            .sum::<f32>()
            * 0.1;
    }
    let noise = white_noise(&mut rng, len, 0.01);
    let noisy = clean.iter().zip(&noise).map(|(c, n)| c + n).collect();
    (clean, noisy, vowel)
}

#[test]
fn priming_keeps_speech_that_starts_at_once() {
    // A recording that opens in the middle of a word. A live stream takes
    // its first frames for the noise floor; with the opening seconds to
    // learn from first, the word is kept.
    let rate = 16_000u32;
    let (clean, noisy, vowel) = vowel_then_noise(rate, 5);
    let live = denoise(rate, statistical(rate), &noisy);

    let mut stream = StreamDenoiser::new(statistical(rate), Alignment::Aligned).unwrap();
    stream.prime(&noisy[..rate as usize * 3]);
    let mut primed = Vec::new();
    for piece in noisy.chunks(777) {
        stream.process(piece, &mut primed);
    }
    stream.finish(&mut primed);
    assert_eq!(
        primed.len(),
        noisy.len(),
        "priming must not shift the audio"
    );

    let before = snr_db(&clean[..vowel], &noisy[..vowel]);
    let live_snr = snr_db(&clean[..vowel], &live[..vowel]);
    let primed_snr = snr_db(&clean[..vowel], &primed[..vowel]);
    assert!(
        primed_snr > live_snr + 6.0 && primed_snr > before,
        "vowel SNR: noisy {before:.1}, live {live_snr:.1}, primed {primed_snr:.1} dB"
    );

    // The noise that follows is removed just the same.
    let tail = rate as usize * 2..;
    let reduction = 20.0 * (rms(&noisy[tail.clone()]) / rms(&primed[tail])).log10();
    assert!(reduction > 20.0, "only {reduction:.1} dB of reduction");
}

#[test]
fn priming_is_per_channel_and_survives_only_until_reset() {
    with_each_model(16_000, primes_each_channel_until_reset);
}

fn primes_each_channel_until_reset(config: Config) {
    let rate = config.sample_rate;
    let (_, noisy, _) = vowel_then_noise(rate, 4);

    // What a stream was primed with is never played.
    let mut quiet = Denoiser::new(config.clone()).unwrap();
    quiet.prime(&noisy);
    let silent = vec![0.0f32; quiet.frame_size()];
    for frame in 0..4 {
        let mut out = vec![1.0f32; quiet.frame_size()];
        quiet.process_frame(&silent, &mut out);
        assert!(out == silent, "frame {frame} holds audio from before");
    }

    // One channel of the pair is primed with the recording, the other with
    // silence, which teaches nothing: that one must match a live stream.
    let silence = vec![0.0f32; noisy.len()];
    let stereo: Vec<f32> = noisy.iter().flat_map(|&s| [s, s]).collect();
    let opening: Vec<f32> = noisy
        .iter()
        .zip(&silence)
        .flat_map(|(&a, &b)| [a, b])
        .collect();
    let mut pair = MultiChannelDenoiser::new(config.clone(), 2, Alignment::Aligned).unwrap();
    pair.prime(&opening);
    let mut out = Vec::new();
    pair.process(&stereo, &mut out);
    pair.finish(&mut out);

    let mut primed = StreamDenoiser::new(config.clone(), Alignment::Aligned).unwrap();
    primed.prime(&noisy);
    let mut left = Vec::new();
    primed.process(&noisy, &mut left);
    primed.finish(&mut left);
    let live = denoise(rate, config.clone(), &noisy);
    assert_ne!(left, live, "priming should change the result");
    for (i, [l, r]) in out.as_chunks().0.iter().enumerate() {
        assert_eq!(*l, left[i], "primed channel, sample {i}");
        assert_eq!(*r, live[i], "unprimed channel, sample {i}");
    }

    // The opening may arrive in pieces of whole frames.
    let frame = primed.frame_size();
    let mut pieces = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    for piece in noisy.chunks(frame * 7) {
        pieces.prime(piece);
    }
    let mut same = Vec::new();
    pieces.process(&noisy, &mut same);
    pieces.finish(&mut same);
    assert_eq!(same, left, "priming in pieces");

    // A reset forgets the profile; priming with nothing is harmless.
    primed.reset();
    primed.prime(&[]);
    let mut again = Vec::new();
    primed.process(&noisy, &mut again);
    primed.finish(&mut again);
    assert_eq!(again, live);
}

#[test]
fn an_empty_piece_is_accepted_with_any_number_of_channels() {
    for channels in [1usize, 2, 6] {
        let mut stream =
            MultiChannelDenoiser::new(Config::new(16_000), channels, Alignment::Streaming).unwrap();
        let mut out = Vec::new();
        stream.prime(&[]);
        assert_eq!(stream.process(&[], &mut out), 0, "{channels} channels");
        assert!(out.is_empty());
    }
}

/// Numbers too small for ordinary arithmetic (denormals) cost x86 dozens of
/// times the usual per operation; they must not reach the transform.
#[test]
fn input_below_any_audible_level_is_silence() {
    with_each_model(16_000, takes_the_inaudible_for_silence);
}

fn takes_the_inaudible_for_silence(config: Config) {
    let mut denoiser = Denoiser::new(config).unwrap();
    let hop = denoiser.frame_size();
    let mut out = vec![1.0f32; hop];
    for level in [1e-39f32, -1e-32, 1e-20, f32::MIN_POSITIVE] {
        for _ in 0..4 {
            denoiser.process_frame(&vec![level; hop], &mut out);
            assert!(
                out.iter().all(|&y| y == 0.0),
                "input {level:e} left {:e}",
                out[0]
            );
        }
    }
    // An ordinary quiet signal is not cut off: -120 dB passes.
    let quiet: Vec<f32> = (0..hop).map(|n| 1e-6 * (n as f32 * 0.3).sin()).collect();
    for _ in 0..3 {
        denoiser.process_frame(&quiet, &mut out);
    }
    assert!(out.iter().any(|&y| y != 0.0));
}

#[test]
fn a_rate_is_supported_exactly_when_a_denoiser_can_be_made() {
    for rate in (0..=200_000u32).step_by(50) {
        let supported = quell::is_supported_sample_rate(rate);
        assert_eq!(
            supported,
            Denoiser::new(Config::new(rate)).is_ok(),
            "{rate} Hz"
        );
    }
}

#[test]
fn unusual_rates_work_like_the_others() {
    let mut rng = Rng::new(17);
    for rate in [8_100, 14_800, 16_100, 24_000, 88_200, 192_000] {
        let x = white_noise(&mut rng, rate as usize / 5, 0.1);
        with_each_model(rate, |config| {
            // Nothing is taken away, so that every sample is known.
            let config = config.attenuation_limit_db(0.0).high_pass(false);
            let out = denoise(rate, config, &x);
            let worst = x.iter().zip(&out).map(|(a, b)| (a - b).abs());
            let worst = worst.fold(0.0, f32::max);
            assert!(worst < 1e-5, "{rate} Hz: off by {worst}");
        });
    }
}
