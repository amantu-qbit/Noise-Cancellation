//! An app that is late. Core Audio mixes from a buffer of one period, so the driver then gets what
//! that place still holds from the last time, as a busy Mac with macOS 26.7.3 has shown.
#![cfg(not(target_os = "macos"))]

mod common;

use common::{global, Server};
use quell_microphone::abi::*;
use quell_microphone::clock::PERIOD;
use quell_microphone::system::set_host_time;
use quell_microphone::DELAY;

const BLOCK: usize = 512;

/// A sound of which no two samples within five minutes are the same.
fn sound(time: u64) -> f32 {
    let number = time.wrapping_mul(0x9E37_79B1) & 0xFF_FFFF;
    number as f32 / 8_388_608.0 - 1.0
}

fn operate(server: &Server, device: ObjectId, operation: u32, time: u64, samples: &mut [f32]) {
    let stream = server
        .list(device, global(device::STREAMS))
        .expect("streams")[0];
    let stamp = TimeStamp {
        sample_time: time as f64,
        flags: value::TIME_HAS_SAMPLES,
        ..Default::default()
    };
    let mut cycle = Cycle::default();
    if operation == operation::WRITE_MIX {
        cycle.output_time = stamp;
    } else {
        cycle.input_time = stamp;
    }
    server
        .operate((device, stream), 1, operation, &cycle, samples)
        .expect("a cycle");
}

/// Plays blocks of which one in `rare` is late, and counts the samples of the microphone that are
/// right, silent, and old.
fn play(rare: u64) -> [u64; 3] {
    set_host_time(1);
    let server = Server::start();
    server.start_io(server.feed, 1).expect("the feed starts");
    server
        .start_io(server.microphone, 2)
        .expect("the microphone starts");
    let period = PERIOD as usize;
    let mut buffer = vec![0.0_f32; period];
    let (mut dice, mut counts) = (1_u64, [0; 3]);
    for block in 0..20_000_u64 {
        let time = block * BLOCK as u64;
        let place = time as usize % period;
        let new: Vec<f32> = (time..).take(BLOCK).map(sound).collect();
        dice = dice.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let is_late = (dice >> 33) % rare == 0;
        if !is_late {
            buffer[place..][..BLOCK].copy_from_slice(&new);
        }
        let mut mix = buffer[place..][..BLOCK].to_vec();
        operate(&server, server.feed, operation::WRITE_MIX, time, &mut mix);
        // The block of an app that is late still gets into the buffer, after it was mixed.
        buffer[place..][..BLOCK].copy_from_slice(&new);

        let mut heard = [f32::NAN; BLOCK];
        let start = time + DELAY as u64;
        operate(
            &server,
            server.microphone,
            operation::READ_INPUT,
            start,
            &mut heard,
        );
        for (time, sample) in (time..).zip(heard) {
            let kind = match sample {
                sample if sample == sound(time) => 0,
                0.0 => 1,
                _ => 2,
            };
            counts[kind] += 1;
        }
    }
    counts
}

/// What is late leaves a gap, and nothing else is heard in its place. Only where the app was late
/// twice running, the driver has never seen what comes out of the buffer.
#[test]
fn a_block_that_is_late_is_not_heard_as_old_sound() {
    for rare in [100, 30, 10] {
        let [right, silent, old] = play(rare);
        println!("one block in {rare} is late: {right} right, {silent} silent, {old} old");
        assert!(old * rare <= 2 * (silent + old), "old sound");
    }
    assert_eq!(play(1_000)[2], 0);
}

/// If the app hangs, Core Audio goes round and round in its buffer. The others in the call are not
/// to hear the last third of a second over and over.
#[test]
fn an_app_that_hangs_is_silent() {
    set_host_time(1);
    let server = Server::start();
    server.start_io(server.feed, 1).expect("the feed starts");
    server
        .start_io(server.microphone, 2)
        .expect("the microphone starts");
    let buffer: Vec<f32> = (0..).take(PERIOD as usize).map(sound).collect();
    let (mut loud, mut all) = (0, 0);
    for block in 0..10_000_u64 {
        let time = block * BLOCK as u64;
        let mut mix = buffer[time as usize % buffer.len()..][..BLOCK].to_vec();
        operate(&server, server.feed, operation::WRITE_MIX, time, &mut mix);
        let mut heard = [f32::NAN; BLOCK];
        let start = time + DELAY as u64;
        operate(
            &server,
            server.microphone,
            operation::READ_INPUT,
            start,
            &mut heard,
        );
        if time >= u64::from(PERIOD) {
            loud += heard.iter().filter(|&&sample| sample != 0.0).count();
            all += BLOCK;
        }
    }
    println!("the app hangs: {loud} of {all} samples are old sound");
    assert_eq!(loud, 0);
}
