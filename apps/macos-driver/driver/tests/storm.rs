//! Attempts to break the driver: random questions with rooms that are too small or crooked, wrong
//! objects, null, and all of that while sound is running in other threads.
#![cfg(not(target_os = "macos"))]

mod common;

use common::{check, Server};
use quell_microphone::abi::*;
use quell_microphone::system::{self, set_host_time};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn of<T: Copy>(&mut self, items: &[T]) -> T {
        items[(self.next() % items.len() as u64) as usize]
    }
}

fn selectors() -> Vec<u32> {
    let mut all: Vec<u32> = Vec::new();
    for list in [object::ALL, plug_in::ALL, device::ALL, stream::ALL] {
        all.extend(list.iter().map(|&(_, selector)| selector));
    }
    // What HAL and apps ask for as well: the box, custom properties, controls, HAL's own.
    for code in [
        b"cust", b"box#", b"uidb", b"volm", b"mute", b"fsiz", b"gone", b"oink", b"slay", b"oplg",
        b"tapd", b"vAd+",
    ] {
        all.push(u32::from_be_bytes(*code));
    }
    all
}

const OBJECTS: [u32; 9] = [0, 1, 2, 3, 4, 5, 6, 7, u32::MAX];
const GUARD: u8 = 0xA5;

fn storm(server: &Server, seed: u64, rounds: u32) {
    let mut dice = Dice(seed);
    let selectors = selectors();
    let scopes = [
        scope::GLOBAL,
        scope::INPUT,
        scope::OUTPUT,
        scope::PLAY_THROUGH,
        scope::ANY,
        0,
        7,
    ];
    let elements = [0_u32, 1, 2, u32::MAX];
    let mut room = [GUARD; 256];
    let before = system::objects();
    for _ in 0..rounds {
        let address = Address {
            selector: dice.of(&selectors),
            scope: dice.of(&scopes),
            element: if dice.next().is_multiple_of(4) {
                dice.of(&elements)
            } else {
                0
            },
        };
        let object = dice.of(&OBJECTS);
        let table = server.table();
        let is_uid = address.selector == plug_in::DEVICE_WITH_UID;
        let text =
            system::Object::text(dice.of(&["QuellMicrophone", "QuellMicrophoneFeed", "", "x"]))
                .expect("a text")
                .into_raw();
        let numbers = [dice.of(&[class::DEVICE, class::STREAM, class::OBJECT, 0]); 4];
        let (qualifier, qualifier_size): (*const c_void, u32) = if is_uid {
            (ptr::from_ref(&text).cast(), dice.of(&[0, 4, 8]))
        } else {
            (numbers.as_ptr().cast(), dice.of(&[0, 1, 4, 8, 16, 7]))
        };
        let size_room = (dice.next() % 130) as u32;
        let offset = (dice.next() % 9) as usize;
        room.fill(GUARD);
        let (mut size, mut wanted) = (u32::MAX, u32::MAX);
        // SAFETY: every pointer is valid for what the sizes say.
        let (has, status_size, status) = unsafe {
            let has = (table.has_property)(server.driver, object, 0, &address);
            let status_size = (table.get_property_data_size)(
                server.driver,
                object,
                0,
                &address,
                qualifier_size,
                qualifier,
                &mut wanted,
            );
            let status = (table.get_property_data)(
                server.driver,
                object,
                0,
                &address,
                qualifier_size,
                qualifier,
                size_room,
                &mut size,
                room[offset..].as_mut_ptr().cast(),
            );
            (has, status_size, status)
        };
        assert!(has <= 1);
        if status == 0 {
            assert_eq!(has, 1, "{address:?} of {object} is told, but not there");
            assert_eq!(status_size, 0);
            assert!(
                size <= size_room && size <= wanted,
                "{address:?}: {size} of {wanted} in {size_room}"
            );
            // Whoever gives a pointer to an object gives one that we have to release.
            let is_text = [
                object::NAME,
                object::MANUFACTURER,
                object::FIRMWARE_VERSION,
                device::UID,
                device::MODEL_UID,
                device::ICON,
                plug_in::RESOURCE_BUNDLE,
            ];
            if is_text.contains(&address.selector) {
                assert_eq!(size, 8);
                // SAFETY: the driver has written a pointer there.
                let pointer = unsafe {
                    room[offset..]
                        .as_ptr()
                        .cast::<*const c_void>()
                        .read_unaligned()
                };
                // SAFETY: the driver gave it to us.
                drop(unsafe { system::Object::from_raw(pointer) });
            }
        }
        let end = offset + if status == 0 { size as usize } else { 0 };
        assert!(room[..offset].iter().all(|&byte| byte == GUARD));
        assert!(
            room[end..].iter().all(|&byte| byte == GUARD),
            "{address:?} of {object} wrote too much"
        );
        // Setting random bytes changes nothing.
        let mut settable = 9;
        // SAFETY: as above.
        unsafe {
            (table.is_property_settable)(server.driver, object, 0, &address, &mut settable);
            (table.set_property_data)(
                server.driver,
                object,
                0,
                &address,
                0,
                ptr::null(),
                size_room,
                room.as_ptr().cast(),
            );
            drop(system::Object::from_raw(text));
        }
        assert!([0, 1, 9].contains(&settable));
    }
    assert_eq!(
        system::objects(),
        before,
        "objects were lost or released twice"
    );
}

#[test]
fn random_questions_do_no_harm() {
    let server = Server::start();
    for seed in 1..=8 {
        storm(
            &server,
            (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
            if cfg!(miri) { 60 } else { 200_000 },
        );
    }
}

#[test]
fn questions_starts_and_stops_do_not_disturb_the_sound() {
    let server = Server::start();
    let done = AtomicBool::new(false);
    let rounds = if cfg!(miri) { 40 } else { 100_000 };
    std::thread::scope(|scope| {
        let mut others = Vec::new();
        for seed in [3_u64, 5, 7] {
            let server = &server;
            others
                .push(scope.spawn(move || {
                    storm(server, seed.wrapping_mul(0xD1B5_4A32_D192_ED03), rounds)
                }));
        }
        let (server, done) = (&server, &done);
        for _ in 0..2 {
            scope.spawn(move || {
                let mut client = 0;
                while !done.load(Ordering::Relaxed) {
                    client += 1;
                    server.start_io(server.microphone, client).expect("starts");
                    server.start_io(server.feed, client).expect("starts");
                    server.stop_io(server.feed, client).expect("stops");
                    server.stop_io(server.microphone, client).expect("stops");
                }
            });
        }
        let play = |device, operation, frames: usize| {
            let mut samples = vec![0_f32; frames];
            let mut start = 0_u64;
            while !done.load(Ordering::Relaxed) {
                for (time, sample) in (start..).zip(&mut samples) {
                    *sample = (time % 8_388_593) as f32 + 1.0;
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
                        let expected = time
                            .checked_sub(256)
                            .map_or(0.0, |t| (t % 8_388_593) as f32 + 1.0);
                        assert!(sample == 0.0 || sample == expected, "{sample} at {time}");
                    }
                }
                start += frames as u64;
            }
        };
        scope.spawn(move || play((server.feed, 5), operation::WRITE_MIX, 480));
        scope.spawn(move || play((server.microphone, 3), operation::READ_INPUT, 512));
        scope.spawn(move || play((server.microphone, 3), operation::READ_INPUT, 64));
        let mut failed = false;
        for other in others {
            failed |= other.join().is_err();
        }
        done.store(true, Ordering::Relaxed);
        assert!(!failed);
    });
}

/// The clock of a Mac that sleeps stands still, one that is off for a while jumps. In both cases
/// time stamps go on, in steps of whole periods, never back and never ahead.
#[test]
fn time_stamps_survive_sleep_and_jumps() {
    set_host_time(1 << 40);
    let server = Server::start();
    let mut dice = Dice(99);
    let (mut last, mut now) = ((-1.0, 0), 1_u64 << 40);
    for _ in 0..if cfg!(miri) { 200 } else { 300_000 } {
        now += dice.of(&[
            0,
            1,
            500 * 512,
            500 * 16_384,
            500 * 16_383,
            24_000_000 * 3_600 * 8,
        ]);
        set_host_time(now);
        let (samples, host, seed) = server
            .zero_time_stamp(server.microphone)
            .expect("a time stamp");
        assert!(samples >= last.0 && host >= last.1 && host <= now && seed == 1);
        assert_eq!(samples % 16_384.0, 0.0);
        assert!(now - host < 500 * 16_384);
        assert_eq!((host - (1 << 40)) as f64, samples * 500.0);
        last = (samples, host);
    }
}

/// Null wherever a pointer may be null.
#[test]
fn null_is_an_error_everywhere() {
    let server = Server::start();
    let (table, driver) = (server.table(), server.driver);
    let address = common::global(device::UID);
    let (mut size, mut byte) = (0_u32, 0_u8);
    // SAFETY: the functions are to check for null.
    unsafe {
        for bad in [ptr::null_mut(), driver] {
            let object = if bad.is_null() { 2 } else { 99 };
            assert_eq!((table.has_property)(bad, object, 0, &address), 0);
            assert!(check((table.get_property_data_size)(
                bad,
                object,
                0,
                &address,
                0,
                ptr::null(),
                &mut size
            ))
            .is_err());
            assert!(check((table.start_io)(bad, object, 0)).is_err());
            assert!(check((table.get_zero_time_stamp)(
                bad,
                object,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut()
            ))
            .is_err());
        }
        assert_eq!((table.has_property)(driver, 2, 0, ptr::null()), 0);
        assert!(check((table.is_property_settable)(
            driver,
            2,
            0,
            ptr::null(),
            &mut byte
        ))
        .is_err());
        assert!(check((table.is_property_settable)(
            driver,
            2,
            0,
            &address,
            ptr::null_mut()
        ))
        .is_err());
        assert!(check((table.get_property_data_size)(
            driver,
            2,
            0,
            &address,
            0,
            ptr::null(),
            ptr::null_mut()
        ))
        .is_err());
        let before = system::objects();
        assert!(check((table.get_property_data)(
            driver,
            2,
            0,
            &address,
            0,
            ptr::null(),
            8,
            ptr::null_mut(),
            ptr::from_mut(&mut size).cast()
        ))
        .is_err());
        assert!(check((table.get_property_data)(
            driver,
            2,
            0,
            &address,
            0,
            ptr::null(),
            8,
            &mut size,
            ptr::null_mut()
        ))
        .is_err());
        assert_eq!(system::objects(), before);
        assert!(check((table.set_property_data)(
            driver,
            2,
            0,
            &address,
            0,
            ptr::null(),
            8,
            ptr::null()
        ))
        .is_err());
        assert!((table.query_interface)(ptr::null_mut(), DRIVER_INTERFACE, ptr::null_mut()) != 0);
        assert!((table.query_interface)(driver.cast(), DRIVER_INTERFACE, ptr::null_mut()) != 0);
        // Whoever releases once too often gets no crash.
        for _ in 0..10 {
            (table.release)(driver.cast());
        }
        assert_eq!((table.has_property)(driver, 2, 0, &address), 1);
    }
}
