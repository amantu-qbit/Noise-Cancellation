//! The echo canceller of the engine, for the training code, which calls it
//! through ctypes; see `echo.py`.

use quell::training::Canceller;
use std::slice::{from_raw_parts, from_raw_parts_mut};

/// Up to 8 kHz, 50 Hz apart.
const BINS: usize = 161;

/// Take the echo of `played` out of `heard`, which are `frames` times 10 ms
/// at `rate`, 16 kHz or more, from the start of a call. `left` receives as
/// many samples, and `hints` the two hints per frame, of `BINS` numbers each.
/// The first `skip` frames are left out of both.
///
/// # Safety
/// The pointers must lead to as much memory as that says.
#[no_mangle]
pub unsafe extern "C" fn cancel(
    rate: usize,
    frames: usize,
    skip: usize,
    heard: *const f32,
    played: *const f32,
    left: *mut f32,
    hints: *mut f32,
) {
    let hop = rate / 100;
    let heard = from_raw_parts(heard, frames * hop);
    let played = from_raw_parts(played, frames * hop);
    let left = from_raw_parts_mut(left, (frames - skip) * hop);
    let hints = from_raw_parts_mut(hints, (frames - skip) * 2 * BINS);
    let mut canceller = Canceller::new(rate as u32).expect("the engine knows the rate");
    let mut out = vec![0.0; hop];
    let mut two = [[0.0; BINS]; 2];
    for (i, (heard, played)) in heard
        .chunks_exact(hop)
        .zip(played.chunks_exact(hop))
        .enumerate()
    {
        let [echo, reference] = &mut two;
        canceller.process(heard, played, &mut out, echo, reference);
        if let Some(i) = i.checked_sub(skip) {
            left[i * hop..][..hop].copy_from_slice(&out);
            hints[i * 2 * BINS..][..2 * BINS].copy_from_slice(two.as_flattened());
        }
    }
}
