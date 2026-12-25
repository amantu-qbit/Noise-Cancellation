//! The audio path must not touch the heap once a suppressor is built.

use quell::synth::{white_noise, Rng};
use quell::{Config, Denoiser, Model};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    /// Of this thread alone: the one that runs the tests allocates as well, when it reports that
    /// a test takes long.
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    ALLOCATIONS.set(ALLOCATIONS.get() + 1);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn processing_frames_never_allocates() {
    for model in Model::ALL {
        for rate in [8_000u32, 16_000, 44_100, 48_000] {
            run_and_count(Config::new(rate).model(model));
            run_and_count(Config::new(rate).model(model).echo_cancellation(true));
            run_and_count(Config::new(rate).model(model).voice_enhancement(true));
            run_and_count(Config::new(rate).model(model).only_near(true));
        }
    }
}

fn run_and_count(config: Config) {
    let (model, rate) = (config.model, config.sample_rate);
    let mut rng = Rng::new(rate as u64);
    let mut denoiser = Denoiser::new(config).unwrap();
    let hop = denoiser.frame_size();
    let audio = white_noise(&mut rng, hop * 300, 0.1);
    let pcm: Vec<i16> = audio.iter().map(|&s| (s * 32767.0) as i16).collect();
    let mut out = vec![0.0f32; hop];
    let mut out_pcm = vec![0i16; hop];
    let mut in_place = vec![0.0f32; hop];

    // Warm up, then count.
    denoiser.play(&audio[..hop]);
    denoiser.process_frame(&audio[..hop], &mut out);
    let before = ALLOCATIONS.get();
    let voice = denoiser.config().voice_enhancement;
    let near = denoiser.config().only_near;
    for (frame, pcm_frame) in audio.chunks_exact(hop).zip(pcm.chunks_exact(hop)) {
        denoiser.set_voice_enhancement(!voice);
        denoiser.set_voice_enhancement(voice);
        denoiser.set_only_near(!near);
        denoiser.set_only_near(near);
        denoiser.play(frame);
        denoiser.process_frame(frame, &mut out);
        denoiser.play_i16(pcm_frame);
        denoiser.process_frame_i16(pcm_frame, &mut out_pcm);
        in_place.copy_from_slice(frame);
        denoiser.process_frame_in_place(&mut in_place);
    }
    denoiser.reset();
    let after = ALLOCATIONS.get();
    assert_eq!(
        after, before,
        "{model}, {rate} Hz: the audio path allocated"
    );
}
