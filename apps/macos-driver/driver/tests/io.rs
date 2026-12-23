//! Sound through the driver. The clock is in the hands of the tests, so an hour takes seconds.
#![cfg(not(target_os = "macos"))]

mod common;

use common::{check, global, Server};
use quell_microphone::abi::*;
use quell_microphone::clock::PERIOD;
use quell_microphone::system::{host_time, set_host_time};
use quell_microphone::DELAY;
use std::alloc::{GlobalAlloc, System};
use std::cell::Cell;
use std::ptr;

/// Host ticks per frame, as on Apple silicon.
const TICKS: u64 = 500;
/// The host time at which the driver is loaded: the Mac has been running for a while.
const LOADED: u64 = 86_400 * SECOND * TICKS + 123;
/// Frames in a second.
const SECOND: u64 = 48_000;
/// The delay of the microphone.
const BEHIND: u64 = DELAY as u64;

fn start_server() -> Server {
    set_host_time(LOADED);
    Server::start()
}

/// The sample time by the host's clock.
fn now() -> u64 {
    (host_time() - LOADED) / TICKS
}

fn set_now(time: u64) {
    set_host_time(LOADED + time * TICKS);
}

/// A sound of which no two samples within five minutes are the same.
fn sound(time: u64) -> f32 {
    let number = time.wrapping_mul(0x9E37_79B1) & 0xFF_FFFF;
    number as f32 / 8_388_608.0 - 1.0
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) % limit.max(1)
    }
}

/// An app that records from a device or plays into one, block by block, as Core Audio runs it.
struct App<'a> {
    server: &'a Server,
    device: ObjectId,
    stream: ObjectId,
    client: u32,
    operation: u32,
    /// Sample time of the next block to be recorded, or at which the next one is to be played.
    next: u64,
    /// Sample time at which the app is woken next.
    woken: u64,
    samples: Vec<f32>,
    cycles: u64,
}

impl<'a> App<'a> {
    fn start(server: &'a Server, device: ObjectId, client: u32, frames: usize) -> Self {
        let table = server.table();
        // SAFETY: the driver is a valid one and does not look at the client.
        let status = unsafe { (table.add_device_client)(server.driver, device, ptr::dangling()) };
        assert_eq!(status, 0);
        server.start_io(device, client).expect("the device starts");

        let is_done = |operation: &u32| {
            let (will_do, in_place) = server.will_do(device, *operation).expect("an answer");
            assert!(in_place);
            will_do
        };
        let operations = operation::ALL.iter().map(|&(_, operation)| operation);
        let done: Vec<u32> = operations.filter(is_done).collect();
        assert_eq!(
            done.len(),
            1,
            "a device with one stream either records or plays"
        );

        let now = sample_time(server, device);
        let plays = done[0] == operation::WRITE_MIX;
        let frames_ahead = frames as u64;
        Self {
            server,
            device,
            stream: server
                .list(device, global(device::STREAMS))
                .expect("streams")[0],
            client,
            operation: done[0],
            next: if plays { now + frames_ahead } else { now },
            woken: if plays { now } else { now + frames_ahead },
            samples: vec![f32::NAN; frames],
            cycles: 0,
        }
    }

    fn plays(&self) -> bool {
        self.operation == operation::WRITE_MIX
    }

    /// Runs one cycle and returns the sample time of the block that was recorded or played.
    fn run(&mut self) -> u64 {
        let start = self.next;
        if self.plays() {
            for (time, sample) in (start..).zip(&mut self.samples) {
                *sample = sound(time);
            }
        }
        self.cycles += 1;
        let time = TimeStamp {
            sample_time: start as f64,
            host_time: LOADED + start * TICKS,
            flags: value::TIME_HAS_SAMPLES | value::TIME_HAS_HOST,
            ..Default::default()
        };
        let mut cycle = Cycle {
            counter: self.cycles,
            nominal_frames: self.samples.len() as u32,
            main_ticks_per_frame: TICKS as f64,
            device_ticks_per_frame: TICKS as f64,
            ..Default::default()
        };
        // The time of the side that a device does not have is all zeros.
        *if self.plays() {
            &mut cycle.output_time
        } else {
            &mut cycle.input_time
        } = time;
        let device = (self.device, self.stream);
        self.server
            .operate(
                device,
                self.client,
                self.operation,
                &cycle,
                &mut self.samples,
            )
            .expect("a cycle");
        self.next += self.samples.len() as u64;
        self.woken += self.samples.len() as u64;
        start
    }

    fn stop(self) {
        self.server
            .stop_io(self.device, self.client)
            .expect("the device stops");
        let table = self.server.table();
        // SAFETY: the driver is a valid one and does not look at the client.
        let status = unsafe {
            (table.remove_device_client)(self.server.driver, self.device, ptr::dangling())
        };
        assert_eq!(status, 0);
    }
}

/// The present sample time of a device, worked out from its time stamps as Core Audio does it.
fn sample_time(server: &Server, device: ObjectId) -> u64 {
    let (samples, host, seed) = server.zero_time_stamp(device).expect("a time stamp");
    assert_eq!(seed, 1);
    assert_eq!(samples % f64::from(PERIOD), 0.0);
    let since = host_time()
        .checked_sub(host)
        .expect("a time stamp that is not in the future");
    assert!(since < u64::from(PERIOD) * TICKS, "there is a later one");
    samples as u64 + since / TICKS
}

/// Lets apps run side by side until the sample time `end`, each woken up to `late` frames too
/// late, and hands every recorded block with its sample time to `heard`.
fn run(
    apps: &mut [(&mut App, u64)],
    end: u64,
    dice: &mut Dice,
    mut heard: impl FnMut(u32, u64, &[f32]),
) {
    let mut due: Vec<u64> = apps
        .iter()
        .map(|(app, _)| app.woken.max(self::now()))
        .collect();
    loop {
        let (index, &now) = due
            .iter()
            .enumerate()
            .min_by_key(|(_, &time)| time)
            .expect("apps");
        if now >= end {
            return;
        }
        set_now(now);
        let (app, late) = &mut apps[index];
        assert_eq!(sample_time(app.server, app.device), now);
        let start = app.run();
        if !app.plays() {
            heard(app.client, start, &app.samples);
        }
        // Whoever is late is not late for what comes after it.
        due[index] = (app.woken + dice.below(*late + 1)).max(now);
    }
}

fn is_running(server: &Server, device: ObjectId) -> bool {
    server.value::<u32>(device, global(device::IS_RUNNING)) == Ok(1)
}

#[test]
fn an_hour_of_sound_reaches_two_apps_without_a_flaw() {
    let server = start_server();
    let mut dice = Dice(1);
    let length = if cfg!(miri) {
        SECOND / 10
    } else {
        3_600 * SECOND
    };
    let mut feed = App::start(&server, server.feed, 1, 480);
    let mut one = App::start(&server, server.microphone, 2, 512);
    let mut other = App::start(&server, server.microphone, 3, 1_024);
    let first = feed.next;

    let mut frames = [0_u64; 4];
    let mut apps = [(&mut feed, 300), (&mut one, 100), (&mut other, 2_000)];
    run(&mut apps, length, &mut dice, |client, start, samples| {
        for (time, &sample) in (start..).zip(samples) {
            let expected = match time.checked_sub(BEHIND) {
                Some(played) if played >= first => sound(played),
                _ => 0.0,
            };
            assert_eq!(sample, expected, "client {client} at {time}");
        }
        frames[client as usize] += samples.len() as u64;
    });
    // Nobody has skipped anything, up to the block that was not over at the end.
    assert!(frames[2] + 2 * 512 >= length && frames[3] + 2 * 1_024 + 2_000 >= length);
}

/// The delay is there for this: Quell may play a block that much too late, and nobody hears it.
#[test]
fn a_feed_that_is_late_by_less_than_the_delay_leaves_no_gap() {
    let gaps = |late: u64| {
        let server = start_server();
        let mut feed = App::start(&server, server.feed, 1, 256);
        let mut microphone = App::start(&server, server.microphone, 2, 64);
        let first = feed.next;
        let (mut gaps, end) = (0, if cfg!(miri) { 2_000 } else { 60 * SECOND });
        let mut apps = [(&mut feed, late), (&mut microphone, 0)];
        run(&mut apps, end, &mut Dice(2), |_, start, samples| {
            for (time, &sample) in (start..).zip(samples) {
                let Some(played) = time.checked_sub(BEHIND).filter(|&time| time >= first) else {
                    continue;
                };
                if sample != sound(played) {
                    // What comes too late is missing. Nothing else is ever heard in its place.
                    assert_eq!(sample, 0.0);
                    gaps += 1;
                }
            }
        });
        gaps
    };
    // A block is played one block ahead, so it is only late after the time of a whole one.
    assert_eq!(gaps(256 + BEHIND - 1), 0);
    if !cfg!(miri) {
        assert!(gaps(256 + BEHIND + 100) > 0);
    }
}

#[test]
fn the_largest_blocks_and_readers_that_oversleep_fit_into_the_ring() {
    let server = start_server();
    let mut feed = App::start(&server, server.feed, 1, 4_096);
    let mut microphone = App::start(&server, server.microphone, 2, 4_096);
    let first = feed.next;
    let end = if cfg!(miri) { 9_000 } else { 60 * SECOND };
    let mut apps = [(&mut feed, 4_000), (&mut microphone, 20_000)];
    run(&mut apps, end, &mut Dice(3), |_, start, samples| {
        for (time, &sample) in (start..).zip(samples) {
            let played = time.checked_sub(BEHIND).filter(|&time| time >= first);
            assert_eq!(sample, played.map_or(0.0, sound), "at {time}");
        }
    });
}

#[test]
fn there_is_silence_before_during_and_after_a_pause_of_the_feed() {
    let server = start_server();
    let mut dice = Dice(4);
    let mut microphone = App::start(&server, server.microphone, 7, 160);
    let mut played = Vec::new();
    let mut recorded = Vec::new();
    let mut listen = |apps: &mut [(&mut App, u64)], end| {
        run(apps, end, &mut dice, |_, _, samples| {
            recorded.extend_from_slice(samples)
        });
    };

    // Twice: silence, then sound for a while. The pauses are longer than the ring, so that old
    // sound would come round again if nothing kept it from doing so.
    let (pause, talk) = if cfg!(miri) {
        (600, 600)
    } else {
        (SECOND, 3 * SECOND)
    };
    let mut end = 0;
    for _ in 0..2 {
        end += pause;
        listen(&mut [(&mut microphone, 0)], end);
        let mut feed = App::start(&server, server.feed, 1, 240);
        let first = feed.next;
        end += talk;
        listen(&mut [(&mut feed, 100), (&mut microphone, 50)], end);
        played.push(first..feed.next);
        feed.stop();
        assert!(!is_running(&server, server.feed) && is_running(&server, server.microphone));
    }
    end += pause;
    listen(&mut [(&mut microphone, 0)], end);
    microphone.stop();

    assert!(recorded.len() as u64 > 2 * (pause + talk));
    for (time, &sample) in (0..).zip(&recorded) {
        let source = u64::checked_sub(time, BEHIND);
        let source = source.filter(|time| played.iter().any(|range| range.contains(time)));
        assert_eq!(sample, source.map_or(0.0, sound), "at {time}");
    }
}

#[test]
fn both_devices_have_one_time_line() {
    let server = start_server();
    let mut dice = Dice(5);
    let steps = if cfg!(miri) { 100 } else { 100_000 };
    for _ in 0..steps {
        set_host_time(host_time() + dice.below(20_000_000));
        let stamp = server
            .zero_time_stamp(server.microphone)
            .expect("a time stamp");
        assert_eq!(server.zero_time_stamp(server.feed), Ok(stamp));
        // Every time stamp lies on the same line, however many were passed over.
        assert_eq!(stamp.1, LOADED + stamp.0 as u64 * TICKS);
        assert_eq!(sample_time(&server, server.feed), now());
    }
}

#[test]
fn a_device_runs_as_long_as_somebody_uses_it() {
    let server = start_server();
    let (microphone, feed) = (server.microphone, server.feed);
    assert!(!is_running(&server, microphone) && !is_running(&server, feed));
    server
        .start_io(microphone, 1)
        .expect("the first app starts");
    server
        .start_io(microphone, 2)
        .expect("the second app starts");
    assert!(is_running(&server, microphone) && !is_running(&server, feed));
    server.stop_io(microphone, 1).expect("the first app stops");
    assert!(is_running(&server, microphone));
    server.stop_io(microphone, 2).expect("the second app stops");
    assert!(!is_running(&server, microphone));

    // One stop too many is an error, and does not make up for a later start.
    assert_eq!(server.stop_io(microphone, 2), Err(error::ILLEGAL_OPERATION));
    server.start_io(microphone, 3).expect("a third app starts");
    assert!(is_running(&server, microphone));
    for nothing in [0, value::PLUG_IN_OBJECT, 3, 5, 6, u32::MAX] {
        assert_eq!(server.start_io(nothing, 1), Err(error::BAD_DEVICE));
        assert_eq!(server.stop_io(nothing, 1), Err(error::BAD_DEVICE));
    }
}

#[test]
fn wrong_requests_for_sound_are_errors() {
    let server = start_server();
    let streams = |device| server.list::<ObjectId>(device, global(device::STREAMS));
    let input = (
        server.microphone,
        streams(server.microphone).expect("streams")[0],
    );
    let output = (server.feed, streams(server.feed).expect("streams")[0]);
    let (read, write) = (operation::READ_INPUT, operation::WRITE_MIX);
    let cycle = Cycle::default();
    let mut samples = [1.0; 8];
    let mut ask = |device, operation| server.operate(device, 1, operation, &cycle, &mut samples);
    assert_eq!(ask((99, input.1), read), Err(error::BAD_DEVICE));
    assert_eq!(ask((input.1, input.1), read), Err(error::BAD_DEVICE));
    assert_eq!(ask((input.0, output.1), read), Err(error::BAD_STREAM));
    assert_eq!(ask(input, write), Err(error::UNSUPPORTED_OPERATION));
    assert_eq!(ask(output, read), Err(error::UNSUPPORTED_OPERATION));
    assert_eq!(
        ask(output, operation::MIX_OUTPUT),
        Err(error::UNSUPPORTED_OPERATION)
    );
    assert_eq!(samples, [1.0; 8]);
    assert_eq!(server.operate(input, 1, read, &cycle, &mut []), Ok(()));

    let (table, driver, nothing) = (server.table(), server.driver, ptr::null_mut());
    let run = |cycle, main| {
        // SAFETY: every pointer is null, crooked or valid, and the functions check for that.
        check(unsafe {
            (table.do_io_operation)(driver, input.0, input.1, 1, read, 4, cycle, main, nothing)
        })
    };
    let main = samples.as_mut_ptr();
    assert_eq!(run(&cycle, nothing), Err(error::ILLEGAL_OPERATION));
    assert_eq!(
        run(&cycle, main.cast::<u8>().wrapping_add(1).cast()),
        Err(error::ILLEGAL_OPERATION)
    );
    assert_eq!(run(ptr::null(), main.cast()), Err(error::ILLEGAL_OPERATION));
    assert_eq!(run(&cycle, main.cast()), Ok(()));

    assert_eq!(server.zero_time_stamp(99), Err(error::BAD_DEVICE));
    assert_eq!(server.will_do(99, read), Err(error::BAD_DEVICE));
    assert_eq!(server.will_do(input.0, 0), Ok((false, true)));
    let (mut time, mut host) = (0.0, 0);
    // SAFETY: as above.
    let status = unsafe {
        (table.get_zero_time_stamp)(driver, input.0, 1, &mut time, &mut host, ptr::null_mut())
    };
    assert_eq!(status, error::ILLEGAL_OPERATION);
}

#[test]
fn a_sample_time_has_to_make_sense() {
    let server = start_server();
    let (input, output) = ((server.microphone, 3), (server.feed, 5));
    let mut samples = [0.5; 32];
    let mut ask = |device, operation, sample_time| {
        let time = TimeStamp {
            sample_time,
            ..Default::default()
        };
        let cycle = Cycle {
            input_time: time,
            output_time: time,
            ..Default::default()
        };
        samples.fill(0.5);
        let result = server.operate(device, 1, operation, &cycle, &mut samples);
        result.map(|()| samples)
    };
    for time in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e300, -1e300] {
        let illegal = Err(error::ILLEGAL_OPERATION);
        assert_eq!(ask(input, operation::READ_INPUT, time), illegal);
        assert_eq!(ask(output, operation::WRITE_MIX, time), illegal);
    }
    // What is recorded in the first moments lies before the start of the clock. This is no error.
    assert_eq!(ask(input, operation::READ_INPUT, -100.0), Ok([0.0; 32]));
    assert_eq!(ask(output, operation::WRITE_MIX, -100.0), Ok([0.5; 32]));
    let later = f64::from(DELAY) - 100.0;
    assert_eq!(ask(input, operation::READ_INPUT, later), Ok([0.5; 32]));
    // Times between two samples belong to the nearest one.
    assert_eq!(
        ask(input, operation::READ_INPUT, later + 0.25),
        Ok([0.5; 32])
    );
}

/// Apps and the feed run in threads that know nothing of each other. Whatever a reader gets for a
/// sample time is the sound of that time or silence, never one of another time.
#[test]
fn threads_do_not_disturb_each_other() {
    let server = start_server();
    let blocks = if cfg!(miri) { 6 } else { 20_000 };
    let run = |device, operation, frames: usize| {
        let mut samples = vec![0.0; frames];
        for block in 0..blocks {
            let start = block * frames as u64;
            for (time, sample) in (start..).zip(&mut samples) {
                *sample = sound(time);
            }
            let time = TimeStamp {
                sample_time: start as f64,
                ..Default::default()
            };
            let cycle = Cycle {
                input_time: time,
                output_time: time,
                ..Default::default()
            };
            server
                .operate(device, 1, operation, &cycle, &mut samples)
                .expect("a cycle");
            if operation == operation::READ_INPUT {
                for (time, &sample) in (start..).zip(&samples) {
                    let expected = time.checked_sub(BEHIND).map_or(0.0, sound);
                    assert!(sample == expected || sample == 0.0, "{sample} at {time}");
                }
            }
            assert!(server.zero_time_stamp(device.0).is_ok());
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| run((server.feed, 5), operation::WRITE_MIX, 256));
        scope.spawn(|| run((server.microphone, 3), operation::READ_INPUT, 256));
        scope.spawn(|| run((server.microphone, 3), operation::READ_INPUT, 128));
        scope.spawn(|| {
            for client in 0..blocks as u32 {
                server
                    .start_io(server.microphone, client)
                    .expect("the device starts");
                assert!(is_running(&server, server.microphone));
                server
                    .stop_io(server.microphone, client)
                    .expect("the device stops");
            }
        });
    });
    assert!(!is_running(&server, server.microphone));
}

/// Counts what each thread asks of the allocator.
struct Counting;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: all work is left to the system's allocator.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        // SAFETY: the caller keeps the promises that the system's allocator asks for.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        // SAFETY: as above.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn cycles_neither_allocate_nor_free() {
    let server = start_server();
    let mut feed = App::start(&server, server.feed, 1, 480);
    let mut microphone = App::start(&server, server.microphone, 2, 512);
    let before = ALLOCATIONS.get();
    for _ in 0..100 {
        set_host_time(host_time() + 480 * TICKS);
        sample_time(&server, server.feed);
        feed.run();
        microphone.run();
        server
            .will_do(server.feed, operation::WRITE_MIX)
            .expect("an answer");
    }
    assert_eq!(ALLOCATIONS.get(), before);
    drop(vec![0_u8; 1]);
    assert_eq!(ALLOCATIONS.get(), before + 2, "nobody counts");
}
