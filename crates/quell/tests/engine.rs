//! End-to-end behaviour of the suppressor.

use quell::synth::{mix_at_snr, pink_noise, rms, snr_db, speech_like, white_noise, Rng};
use quell::{Alignment, Config, Denoiser, MultiChannelDenoiser, StreamDenoiser};

fn denoise(rate: u32, config: Config, noisy: &[f32]) -> Vec<f32> {
    assert_eq!(config.sample_rate, rate);
    let mut stream = StreamDenoiser::new(config, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    stream.process(noisy, &mut out);
    stream.finish(&mut out);
    assert_eq!(out.len(), noisy.len());
    out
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
        let out = denoise(rate, Config::new(rate), &noisy);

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

#[test]
fn noise_alone_is_attenuated_by_the_configured_amount() {
    let rate = 16_000;
    let mut rng = Rng::new(7);
    let noise = white_noise(&mut rng, rate as usize * 5, 0.05);
    // The limit is a hard bound; how close the average gets to it depends on
    // how often a loud noise frame is briefly mistaken for speech.
    for (limit, at_least) in [(6.0f32, 5.5f32), (12.0, 11.0), (24.0, 21.0), (36.0, 27.0)] {
        let out = denoise(rate, Config::new(rate).attenuation_limit_db(limit), &noise);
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
    let out = denoise(
        rate,
        Config::new(rate).attenuation_limit_db(0.0).high_pass(false),
        &x,
    );
    for (i, (a, b)) in x.iter().zip(out.iter()).enumerate() {
        assert!((a - b).abs() < 1e-4, "sample {i}: {a} vs {b}");
    }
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
    let out = denoise(rate, Config::new(rate), &noisy);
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
    let reference = denoise(rate, Config::new(rate), &noisy);

    let mut stream = StreamDenoiser::new(Config::new(rate), Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    let mut rest = &noisy[..];
    while !rest.is_empty() {
        let n = (1 + rng.next_u32() as usize % 1500).min(rest.len());
        stream.process(&rest[..n], &mut out);
        rest = &rest[n..];
    }
    stream.finish(&mut out);
    assert_eq!(out, reference);
}

#[test]
fn streaming_alignment_delays_by_one_frame_and_keeps_the_tail() {
    let rate = 16_000;
    let mut rng = Rng::new(15);
    let x = white_noise(&mut rng, 4000 + 37, 0.1);
    let config = Config::new(rate).attenuation_limit_db(0.0).high_pass(false);
    let mut stream = StreamDenoiser::new(config, Alignment::Streaming).unwrap();
    let hop = stream.frame_size();
    let mut out = Vec::new();
    let produced = stream.process(&x, &mut out);
    assert_eq!(produced, x.len() / hop * hop);
    stream.finish(&mut out);
    assert_eq!(out.len(), x.len() + hop);
    for i in 0..x.len() {
        assert!((out[i + hop] - x[i]).abs() < 1e-4, "sample {i}");
    }
    // The stream object is reusable after finish().
    let mut again = Vec::new();
    stream.process(&x, &mut again);
    stream.finish(&mut again);
    assert_eq!(again, out);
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

    let mut a = Denoiser::new(Config::new(rate)).unwrap();
    let mut b = Denoiser::new(Config::new(rate)).unwrap();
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

    let mut stream = StreamDenoiser::new(Config::new(rate), Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    stream.process_i16(&pcm, &mut out);
    stream.finish_i16(&mut out);
    assert_eq!(out.len(), pcm.len());
}

#[test]
fn in_place_matches_out_of_place() {
    let rate = 32_000;
    let mut rng = Rng::new(31);
    let x = white_noise(&mut rng, rate as usize, 0.1);
    let mut a = Denoiser::new(Config::new(rate)).unwrap();
    let mut b = Denoiser::new(Config::new(rate)).unwrap();
    let hop = a.frame_size();
    let mut out = vec![0.0f32; hop];
    for frame in x.chunks_exact(hop) {
        a.process_frame(frame, &mut out);
        let mut same = frame.to_vec();
        b.process_frame_in_place(&mut same);
        assert_eq!(out, same);
    }
}

#[test]
fn portable_and_simd_paths_produce_identical_audio() {
    let rate = 48_000;
    let mut rng = Rng::new(77);
    let len = rate as usize * 2;
    let speech = speech_like(&mut rng, rate, len);
    let noise = pink_noise(&mut rng, len, 0.03);
    let noisy = mix_at_snr(&speech, &noise, 8.0);
    let mut fast = Denoiser::new(Config::new(rate)).unwrap();
    let mut slow = Denoiser::new(Config::new(rate)).unwrap();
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
    let rate = 16_000;
    let mut rng = Rng::new(13);
    let x = white_noise(&mut rng, rate as usize, 0.1);
    let mut d = Denoiser::new(Config::new(rate)).unwrap();
    let hop = d.frame_size();
    let run = |d: &mut Denoiser| {
        let mut out = vec![0.0f32; x.len()];
        for (i, o) in x.chunks_exact(hop).zip(out.chunks_exact_mut(hop)) {
            d.process_frame(i, o);
        }
        out
    };
    let first = run(&mut d);
    d.reset();
    let second = run(&mut d);
    assert_eq!(first, second);
}

#[test]
fn silence_and_hostile_input_are_handled() {
    let rate = 16_000;
    let mut d = Denoiser::new(Config::new(rate)).unwrap();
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
    assert_eq!(d.config().attenuation_limit_db, 30.0);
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

    let mut stereo = MultiChannelDenoiser::new(Config::new(rate), 2, Alignment::Aligned).unwrap();
    let mut out = Vec::new();
    for chunk in interleaved.chunks(2 * 333) {
        stereo.process(chunk, &mut out);
    }
    stereo.finish(&mut out);
    assert_eq!(out.len(), interleaved.len());

    let want_left = denoise(rate, Config::new(rate), &left);
    let want_right = denoise(rate, Config::new(rate), &right);
    for (i, pair) in out.chunks_exact(2).enumerate() {
        assert_eq!(pair[0], want_left[i]);
        assert_eq!(pair[1], want_right[i]);
    }
}
