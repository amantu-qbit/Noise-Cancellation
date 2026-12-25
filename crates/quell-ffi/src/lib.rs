//! C interface to the Quell noise cancellation engine.
//!
//! The functions and their contracts are documented in `include/quell.h`,
//! which is what a C program includes; this file must agree with it. The
//! crate builds a shared library and a static one, both named `quell_ffi`.

use quell::{Config, Denoiser, FrameInfo, Model};
use std::ffi::{c_char, c_int, CStr};
use std::slice;

/// Results of the functions that return an `int`.
pub const QUELL_OK: c_int = 0;
pub const QUELL_ERROR_NULL: c_int = -1;
pub const QUELL_ERROR_RANGE: c_int = -2;

/// The models that [`quell_create_with_model`] knows.
pub const QUELL_MODEL_NEURAL: c_int = 0;
pub const QUELL_MODEL_STATISTICAL: c_int = 1;

/// What a process function returns when it was handed a null pointer.
const NO_RESULT: f32 = -1.0;

/// A denoiser as C sees it: an opaque pointer.
#[derive(Debug)]
pub struct QuellDenoiser {
    denoiser: Denoiser,
    /// What the last frame said about an echo that comes too early.
    echo_ahead: usize,
}

impl QuellDenoiser {
    /// Remember what cannot be returned.
    fn done(&mut self, info: FrameInfo) -> f32 {
        self.echo_ahead = info.echo_ahead;
        info.speech_probability
    }
}

static VERSION: &CStr =
    match CStr::from_bytes_with_nul(concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes()) {
        Ok(version) => version,
        Err(_) => panic!("the version holds a NUL"),
    };

#[unsafe(no_mangle)]
pub extern "C" fn quell_version() -> *const c_char {
    VERSION.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn quell_simd_backend() -> *const c_char {
    let name: &CStr = match quell::simd_backend() {
        "avx512" => c"avx512",
        "avx2" => c"avx2",
        "sse2" => c"sse2",
        "neon" => c"neon",
        _ => c"portable",
    };
    name.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn quell_sample_rate_supported(sample_rate: u32) -> c_int {
    quell::is_supported_sample_rate(sample_rate) as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn quell_create(sample_rate: u32) -> *mut QuellDenoiser {
    quell_create_with_model(sample_rate, QUELL_MODEL_NEURAL)
}

#[unsafe(no_mangle)]
pub extern "C" fn quell_create_with_model(sample_rate: u32, model: c_int) -> *mut QuellDenoiser {
    let model = match model {
        QUELL_MODEL_NEURAL => Model::Neural,
        QUELL_MODEL_STATISTICAL => Model::Statistical,
        _ => return std::ptr::null_mut(),
    };
    match Denoiser::new(Config::new(sample_rate).model(model)) {
        Ok(denoiser) => Box::into_raw(Box::new(QuellDenoiser {
            denoiser,
            echo_ahead: 0,
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// `denoiser` is null or came from [`quell_create`] and has not been
/// destroyed; it is not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_destroy(denoiser: *mut QuellDenoiser) {
    if !denoiser.is_null() {
        // SAFETY: the pointer came from `Box::into_raw` in `quell_create`
        // and ownership returns here, as the caller promises.
        drop(unsafe { Box::from_raw(denoiser) });
    }
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_sample_rate(denoiser: *const QuellDenoiser) -> u32 {
    // SAFETY: null or valid, as the caller promises.
    unsafe { denoiser.as_ref() }.map_or(0, |d| d.denoiser.sample_rate())
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_frame_size(denoiser: *const QuellDenoiser) -> usize {
    // SAFETY: null or valid, as the caller promises.
    unsafe { denoiser.as_ref() }.map_or(0, |d| d.denoiser.frame_size())
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_latency(denoiser: *const QuellDenoiser) -> usize {
    // SAFETY: null or valid, as the caller promises.
    unsafe { denoiser.as_ref() }.map_or(0, |d| d.denoiser.latency_samples())
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_set_attenuation_limit_db(
    denoiser: *mut QuellDenoiser,
    db: f32,
) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    match denoiser.denoiser.set_attenuation_limit_db(db) {
        Ok(()) => QUELL_OK,
        Err(_) => QUELL_ERROR_RANGE,
    }
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_set_high_pass(denoiser: *mut QuellDenoiser, on: c_int) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    denoiser.denoiser.set_high_pass(on != 0);
    QUELL_OK
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_set_echo_cancellation(
    denoiser: *mut QuellDenoiser,
    on: c_int,
) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    denoiser.denoiser.set_echo_cancellation(on != 0);
    denoiser.echo_ahead = 0;
    QUELL_OK
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_set_voice_enhancement(
    denoiser: *mut QuellDenoiser,
    on: c_int,
) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    denoiser.denoiser.set_voice_enhancement(on != 0);
    QUELL_OK
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_set_only_near(denoiser: *mut QuellDenoiser, on: c_int) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    denoiser.denoiser.set_only_near(on != 0);
    QUELL_OK
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using. `played` is null or points to [`quell_frame_size`]
/// samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_play(denoiser: *mut QuellDenoiser, played: *const f32) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    if played.is_null() {
        return QUELL_ERROR_NULL;
    }
    let frame = denoiser.denoiser.frame_size();
    // SAFETY: `frame` readable samples, as the caller promises.
    denoiser
        .denoiser
        .play(unsafe { slice::from_raw_parts(played, frame) });
    QUELL_OK
}

/// # Safety
/// As [`quell_play`], with 16-bit samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_play_i16(denoiser: *mut QuellDenoiser, played: *const i16) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    if played.is_null() {
        return QUELL_ERROR_NULL;
    }
    let frame = denoiser.denoiser.frame_size();
    // SAFETY: `frame` readable samples, as the caller promises.
    denoiser
        .denoiser
        .play_i16(unsafe { slice::from_raw_parts(played, frame) });
    QUELL_OK
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_echo_ahead(denoiser: *const QuellDenoiser) -> usize {
    // SAFETY: null or valid, as the caller promises.
    unsafe { denoiser.as_ref() }.map_or(0, |d| d.echo_ahead)
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using. `input` and `output` are null or point to
/// [`quell_frame_size`] samples each, `output` writable, and are either the
/// same buffer or do not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_process(
    denoiser: *mut QuellDenoiser,
    input: *const f32,
    output: *mut f32,
) -> f32 {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return NO_RESULT;
    };
    if input.is_null() || output.is_null() {
        return NO_RESULT;
    }
    let frame = denoiser.denoiser.frame_size();
    let info = if std::ptr::eq(input, output) {
        // SAFETY: one buffer of `frame` writable samples, as the caller
        // promises; it is only borrowed once.
        let samples = unsafe { slice::from_raw_parts_mut(output, frame) };
        denoiser.denoiser.process_frame_in_place(samples)
    } else {
        // SAFETY: two buffers of `frame` samples that do not overlap, as
        // the caller promises.
        let (input, output) = unsafe {
            (
                slice::from_raw_parts(input, frame),
                slice::from_raw_parts_mut(output, frame),
            )
        };
        denoiser.denoiser.process_frame(input, output)
    };
    denoiser.done(info)
}

/// # Safety
/// As [`quell_process`], with 16-bit samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_process_i16(
    denoiser: *mut QuellDenoiser,
    input: *const i16,
    output: *mut i16,
) -> f32 {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return NO_RESULT;
    };
    if input.is_null() || output.is_null() {
        return NO_RESULT;
    }
    let frame = denoiser.denoiser.frame_size();
    let info = if std::ptr::eq(input, output) {
        // SAFETY: one buffer of `frame` writable samples, as the caller
        // promises; it is only borrowed once.
        let samples = unsafe { slice::from_raw_parts_mut(output, frame) };
        denoiser.denoiser.process_frame_i16_in_place(samples)
    } else {
        // SAFETY: two buffers of `frame` samples that do not overlap, as
        // the caller promises.
        let (input, output) = unsafe {
            (
                slice::from_raw_parts(input, frame),
                slice::from_raw_parts_mut(output, frame),
            )
        };
        denoiser.denoiser.process_frame_i16(input, output)
    };
    denoiser.done(info)
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using. `audio` is null or points to `samples` floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_prime(
    denoiser: *mut QuellDenoiser,
    audio: *const f32,
    samples: usize,
) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    if audio.is_null() {
        return QUELL_ERROR_NULL;
    }
    // SAFETY: `samples` readable floats, as the caller promises.
    denoiser
        .denoiser
        .prime(unsafe { slice::from_raw_parts(audio, samples) });
    QUELL_OK
}

/// # Safety
/// `denoiser` is null or a live denoiser from [`quell_create`] that no other
/// thread is using.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_reset(denoiser: *mut QuellDenoiser) -> c_int {
    // SAFETY: null or valid and not shared, as the caller promises.
    let Some(denoiser) = (unsafe { denoiser.as_mut() }) else {
        return QUELL_ERROR_NULL;
    };
    denoiser.denoiser.reset();
    denoiser.echo_ahead = 0;
    QUELL_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    fn noise(len: usize, seed: &mut u64) -> Vec<f32> {
        (0..len)
            .map(|_| {
                *seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((*seed >> 40) as f32 / (1u64 << 24) as f32 - 0.5) * 0.2
            })
            .collect()
    }

    #[test]
    fn strings_are_terminated() {
        let version = unsafe { CStr::from_ptr(quell_version()) };
        assert_eq!(version.to_str().unwrap(), quell::VERSION);
        let backend = unsafe { CStr::from_ptr(quell_simd_backend()) };
        assert_eq!(backend.to_str().unwrap(), quell::simd_backend());
    }

    #[test]
    fn null_and_bad_arguments_are_reported() {
        assert_eq!(quell_sample_rate_supported(48_000), 1);
        assert_eq!(quell_sample_rate_supported(11_025), 0);
        assert!(quell_create(11_025).is_null());
        unsafe {
            quell_destroy(null_mut());
            assert_eq!(quell_frame_size(null()), 0);
            assert_eq!(quell_sample_rate(null()), 0);
            assert_eq!(quell_latency(null()), 0);
            assert_eq!(quell_echo_ahead(null()), 0);
            assert_eq!(quell_reset(null_mut()), QUELL_ERROR_NULL);
            assert_eq!(quell_set_high_pass(null_mut(), 1), QUELL_ERROR_NULL);
            assert_eq!(quell_set_echo_cancellation(null_mut(), 1), QUELL_ERROR_NULL);
            assert_eq!(quell_set_voice_enhancement(null_mut(), 1), QUELL_ERROR_NULL);
            assert_eq!(quell_set_only_near(null_mut(), 1), QUELL_ERROR_NULL);
            assert_eq!(quell_play(null_mut(), null()), QUELL_ERROR_NULL);
            assert_eq!(quell_play_i16(null_mut(), null()), QUELL_ERROR_NULL);
            assert_eq!(
                quell_set_attenuation_limit_db(null_mut(), 10.0),
                QUELL_ERROR_NULL
            );
            let mut frame = [0.0f32; 160];
            assert!(quell_process(null_mut(), frame.as_ptr(), frame.as_mut_ptr()) < 0.0);

            let d = quell_create(16_000);
            assert!(!d.is_null());
            assert!(quell_process(d, null(), frame.as_mut_ptr()) < 0.0);
            assert!(quell_process(d, frame.as_ptr(), null_mut()) < 0.0);
            assert!(quell_process_i16(d, null(), null_mut()) < 0.0);
            assert_eq!(quell_prime(d, null(), 160), QUELL_ERROR_NULL);
            assert_eq!(quell_play(d, null()), QUELL_ERROR_NULL);
            assert_eq!(quell_play_i16(d, null()), QUELL_ERROR_NULL);
            assert_eq!(quell_set_attenuation_limit_db(d, -1.0), QUELL_ERROR_RANGE);
            assert_eq!(
                quell_set_attenuation_limit_db(d, f32::NAN),
                QUELL_ERROR_RANGE
            );
            assert_eq!(quell_set_attenuation_limit_db(d, 40.0), QUELL_OK);
            quell_destroy(d);
        }
    }

    #[test]
    fn frames_match_the_rust_interface() {
        let rate = 16_000;
        let mut seed = 5;
        let audio = noise(rate as usize, &mut seed);
        let mut reference = Denoiser::new(Config::new(rate)).unwrap();
        let hop = reference.frame_size();
        unsafe {
            let separate = quell_create(rate);
            let in_place = quell_create(rate);
            assert_eq!(quell_frame_size(separate), hop);
            assert_eq!(quell_latency(separate), reference.latency_samples());
            assert_eq!(quell_sample_rate(separate), rate);
            let mut want = vec![0.0f32; hop];
            let mut got = vec![0.0f32; hop];
            for frame in audio.chunks_exact(hop) {
                let info = reference.process_frame(frame, &mut want);
                let speech = quell_process(separate, frame.as_ptr(), got.as_mut_ptr());
                assert_eq!(got, want);
                assert_eq!(speech, info.speech_probability);
                let mut same = frame.to_vec();
                let speech = quell_process(in_place, same.as_ptr(), same.as_mut_ptr());
                assert_eq!(same, want);
                assert_eq!(speech, info.speech_probability);
            }
            quell_destroy(separate);
            quell_destroy(in_place);
        }
    }

    #[test]
    fn an_echo_is_removed_as_by_the_rust_interface() {
        let rate = 16_000;
        let played = noise(rate as usize, &mut 11);
        let heard: Vec<f32> = [0.0; 480].iter().chain(&played).map(|x| 0.5 * x).collect();
        let pcm = |x: &[f32]| -> Vec<i16> { x.iter().map(|v| (v * 32768.0) as i16).collect() };
        let config = Config::new(rate).model(Model::Statistical);
        let mut reference = Denoiser::new(config.echo_cancellation(true)).unwrap();
        let (mut want, mut got, mut narrow) = ([0.0f32; 160], [0.0f32; 160], [0i16; 160]);
        unsafe {
            let d = quell_create_with_model(rate, QUELL_MODEL_STATISTICAL);
            let short = quell_create_with_model(rate, QUELL_MODEL_STATISTICAL);
            assert_eq!(quell_set_echo_cancellation(d, 1), QUELL_OK);
            assert_eq!(quell_set_echo_cancellation(short, 1), QUELL_OK);
            for (p, h) in played
                .as_chunks::<160>()
                .0
                .iter()
                .zip(heard.as_chunks::<160>().0)
            {
                reference.play(p);
                reference.process_frame(h, &mut want);
                assert_eq!(quell_play(d, p.as_ptr()), QUELL_OK);
                quell_process(d, h.as_ptr(), got.as_mut_ptr());
                assert_eq!(got, want);
                assert_eq!(quell_play_i16(short, pcm(p).as_ptr()), QUELL_OK);
                quell_process_i16(short, pcm(h).as_ptr(), narrow.as_mut_ptr());
            }
            let level = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
            let before = level(&heard[heard.len() - 640..][..160]);
            assert!(level(&got) < 1e-3 * before);
            assert!(level(&narrow.map(|v| v as f32 / 32768.0)) < 1e-3 * before);
            // Switched off again, it is as if it had never been there.
            for denoiser in [d, short] {
                assert_eq!(quell_set_echo_cancellation(denoiser, 0), QUELL_OK);
                assert_eq!(quell_play(denoiser, played.as_ptr()), QUELL_OK);
                quell_destroy(denoiser);
            }
        }
    }

    #[test]
    fn an_echo_that_comes_too_early_is_told() {
        let rate = 16_000;
        // It comes 20 ms before the signal of the loudspeaker.
        let heard = noise(4 * rate as usize, &mut 12);
        let played: Vec<f32> = [0.0; 320].iter().chain(&heard).copied().collect();
        let mut out = [0.0f32; 160];
        unsafe {
            let d = quell_create(rate);
            assert_eq!(quell_set_echo_cancellation(d, 1), QUELL_OK);
            let mut told = 0;
            for (h, p) in heard
                .as_chunks::<160>()
                .0
                .iter()
                .zip(played.as_chunks::<160>().0)
            {
                assert_eq!(quell_echo_ahead(d), 0);
                quell_play(d, p.as_ptr());
                quell_process(d, h.map(|x| 0.5 * x).as_ptr(), out.as_mut_ptr());
                told = quell_echo_ahead(d);
                if told > 0 {
                    break;
                }
            }
            assert!((2..=3).contains(&told), "told to wait for {told} frames");
            assert_eq!(quell_reset(d), QUELL_OK);
            assert_eq!(quell_echo_ahead(d), 0);
            quell_destroy(d);
        }
    }

    #[test]
    fn a_voice_is_improved_as_by_the_rust_interface() {
        let rate = 16_000;
        let audio =
            quell::synth::speech_like(&mut quell::synth::Rng::new(3), rate, 4 * rate as usize);
        let quiet: Vec<f32> = audio.iter().map(|x| 0.02 * x).collect();
        let mut reference = Denoiser::new(Config::new(rate)).unwrap();
        let (mut want, mut got) = ([0.0f32; 160], [0.0f32; 160]);
        let (mut before, mut after) = (0.0, 0.0);
        unsafe {
            let d = quell_create(rate);
            for (i, frame) in quiet.as_chunks::<160>().0.iter().enumerate() {
                // On after a second, and off again after the third.
                if i == 100 || i == 300 {
                    reference.set_voice_enhancement(i == 100);
                    let on = (i == 100) as c_int;
                    assert_eq!(quell_set_voice_enhancement(d, on), QUELL_OK);
                }
                reference.process_frame(frame, &mut want);
                quell_process(d, frame.as_ptr(), got.as_mut_ptr());
                assert_eq!(got, want);
                let energy = got.iter().map(|x| x * x).sum::<f32>();
                match i {
                    200..300 => after += energy,
                    320.. => before += energy,
                    _ => {}
                }
            }
            quell_destroy(d);
        }
        assert!(after > 4.0 * before, "{before} -> {after}");
    }

    #[test]
    fn a_model_can_be_chosen() {
        let audio = noise(1600, &mut 7);
        for (number, model) in [
            (QUELL_MODEL_NEURAL, Model::Neural),
            (QUELL_MODEL_STATISTICAL, Model::Statistical),
        ] {
            let config = Config::new(16_000).model(model);
            let mut reference = Denoiser::new(config).unwrap();
            let d = quell_create_with_model(16_000, number);
            let (mut want, mut got) = ([0.0f32; 160], [0.0f32; 160]);
            unsafe {
                assert_eq!(quell_latency(d), reference.latency_samples());
                for frame in audio.as_chunks::<160>().0 {
                    reference.process_frame(frame, &mut want);
                    assert!(quell_process(d, frame.as_ptr(), got.as_mut_ptr()) >= 0.0);
                    assert_eq!(got, want);
                }
                quell_destroy(d);
            }
        }
        assert!(quell_create_with_model(16_000, 2).is_null());
        assert!(quell_create_with_model(16_000, -1).is_null());
        assert!(quell_create_with_model(11_025, QUELL_MODEL_NEURAL).is_null());
    }

    #[test]
    fn sixteen_bit_frames_priming_and_reset_match_too() {
        let rate = 8_000;
        let mut seed = 9;
        let audio = noise(rate as usize, &mut seed);
        let pcm: Vec<i16> = audio.iter().map(|&v| (v * 32768.0) as i16).collect();
        let mut reference = Denoiser::new(Config::new(rate).high_pass(false)).unwrap();
        let hop = reference.frame_size();
        unsafe {
            let d = quell_create(rate);
            assert_eq!(quell_set_high_pass(d, 0), QUELL_OK);
            // Something to forget.
            let mut scrap = pcm[..hop].to_vec();
            quell_process_i16(d, scrap.as_ptr(), scrap.as_mut_ptr());
            assert_eq!(quell_reset(d), QUELL_OK);

            reference.prime(&audio[..rate as usize / 2]);
            assert_eq!(quell_prime(d, audio.as_ptr(), rate as usize / 2), QUELL_OK);
            let mut want = vec![0i16; hop];
            let mut got = vec![0i16; hop];
            for frame in pcm.chunks_exact(hop) {
                let info = reference.process_frame_i16(frame, &mut want);
                let speech = quell_process_i16(d, frame.as_ptr(), got.as_mut_ptr());
                assert_eq!(got, want);
                assert_eq!(speech, info.speech_probability);
            }
            quell_destroy(d);
        }
    }
}
