//! Installs and removes the driver, and shows what Core Audio tells about its devices.

use crate::core_audio::{bytes, device, has, number, numbers, text, Result, GLOBAL, SYSTEM};
use quell_feed::{State, FEED_UID, MICROPHONE_UID};
use quell_microphone::abi::{code, device, object, scope, stream, value};
use quell_microphone::{DELAY, MICROPHONE_NAME};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// How long macOS may take to find all devices again.
const PATIENCE: Duration = Duration::from_secs(10);

pub fn install(bundle: &Path) -> Result<()> {
    let version = quell_feed::version(bundle).ok_or("there is no driver")?;
    println!("version {version} is to be installed");
    println!(
        "installed so far: {:?}, {:?}",
        quell_feed::installed_version(),
        quell_feed::state()
    );
    let old = default_devices();
    let start = Instant::now();
    quell_feed::install(bundle).map_err(|error| error.to_string())?;
    println!("ready after {:.1} seconds", start.elapsed().as_secs_f32());
    let new = default_devices();
    println!("default devices before: {old:?}\ndefault devices now:    {new:?}");

    let running = text(device(FEED_UID)?, device::MODEL_UID, GLOBAL)?;
    println!("the driver that runs says it is {running:?}");
    if quell_feed::installed_version().as_ref() != Some(&version) || !running.ends_with(&version) {
        return Err("another version is in its place".into());
    }
    let is_ours =
        |uid: &Option<String>| [Some(MICROPHONE_UID), Some(FEED_UID)].contains(&uid.as_deref());
    // Only on a Mac without any other microphone may ours become the default one by itself.
    let has_moved = old[0].is_some() && !is_ours(&old[0]) && is_ours(&new[0]);
    if has_moved || new[1..].iter().any(is_ours) {
        return Err("a default device has changed".into());
    }
    Ok(())
}

pub fn remove() -> Result<()> {
    let (old, start) = (default_devices(), Instant::now());
    quell_feed::remove().map_err(|error| error.to_string())?;
    println!("gone after {:.1} seconds", start.elapsed().as_secs_f32());
    let mut new = default_devices();
    println!("default devices before: {old:?}\ndefault devices now:    {new:?}");
    if quell_feed::is_installed() || device(MICROPHONE_UID).is_ok() {
        return Err("something is still there".into());
    }
    let is_missing = |(old, new): (&Option<String>, &Option<String>)| {
        new.is_none() && old.as_deref().is_some_and(|uid| uid != MICROPHONE_UID)
    };
    if old[..2].iter().zip(&new).any(is_missing) {
        return Err("the other devices are not back yet".into());
    }
    // Nobody waits for the one that plays the sounds of the system, but it has to come back.
    let start = Instant::now();
    while old.iter().zip(&new).any(is_missing) {
        if start.elapsed() > PATIENCE {
            return Err("the sounds of the system have lost their device".into());
        }
        thread::sleep(Duration::from_millis(50));
        new = default_devices();
    }
    println!(
        "all of them are back {:.1} seconds later",
        start.elapsed().as_secs_f32()
    );
    Ok(())
}

/// The UIDs of the devices for recording, for playing and for the sounds of the system.
fn default_devices() -> [Option<String>; 3] {
    [b"dIn ", b"dOut", b"sOut"].map(|selector| {
        let device = number(SYSTEM, code(selector), GLOBAL).ok()?;
        text(device, device::UID, GLOBAL).ok()
    })
}

/// The sizes of the blocks that apps may ask for.
const BLOCK_SIZES: u32 = code(b"fsz#");
const ACTUAL_SAMPLE_RATE: u32 = code(b"asrt");

/// What Core Audio itself knows about a device, or would know if the driver offered it.
const MORE: [(&str, u32); 8] = [
    ("kAudioDevicePropertyBufferFrameSize", code(b"fsiz")),
    ("kAudioDevicePropertyBufferFrameSizeRange", BLOCK_SIZES),
    (
        "kAudioDevicePropertyDeviceIsRunningSomewhere",
        code(b"gone"),
    ),
    ("kAudioDevicePropertyActualSampleRate", ACTUAL_SAMPLE_RATE),
    ("kAudioDevicePropertyHogMode", code(b"oink")),
    ("kAudioDevicePropertyStreamConfiguration", code(b"slay")),
    ("kAudioDevicePropertyVolumeScalar", code(b"volm")),
    ("kAudioDevicePropertyMute", code(b"mute")),
];

/// The classes of controls that make a device louder, softer or silent.
const VOLUMES: [u32; 4] = [code(b"vlme"), code(b"mute"), code(b"levl"), code(b"solo")];

pub fn list() -> Result<()> {
    println!(
        "the driver is {:?}: {:?}",
        quell_feed::installed_version(),
        quell_feed::state()
    );
    println!("default devices: {:?}", default_devices());
    let devices = numbers(SYSTEM, code(b"dev#"), GLOBAL)?;
    for &device in &devices {
        let [name, uid] =
            [object::NAME, device::UID].map(|selector| text(device, selector, GLOBAL));
        println!("device {device}: {name:?}, {uid:?}");
    }

    let (microphone, feed) = (device(MICROPHONE_UID)?, device(FEED_UID)?);
    let mut has_volume = false;
    for device in [microphone, feed] {
        println!("\ndevice {device}");
        show(device, &[object::ALL, device::ALL, &MORE]);
        for stream in numbers(device, device::STREAMS, GLOBAL)? {
            println!("\nstream {stream} of device {device}");
            show(stream, &[object::ALL, stream::ALL]);
        }
        // The driver has none, but macOS adds one of its own.
        for control in numbers(device, device::CONTROLS, GLOBAL)? {
            println!("\ncontrol {control} of device {device}");
            show(control, &[object::ALL]);
            let class = number(control, object::CLASS, GLOBAL)?;
            has_volume |= VOLUMES.contains(&class);
        }
    }

    println!();
    let is = |device, selector, scope, expected| number(device, selector, scope) == Ok(expected);
    let is_virtual = |device| is(device, device::TRANSPORT, GLOBAL, value::TRANSPORT_VIRTUAL);
    let name = text(microphone, object::NAME, GLOBAL);
    let rate = bytes(microphone, device::SAMPLE_RATE, GLOBAL);
    let is_default = default_devices()
        .iter()
        .flatten()
        .any(|uid| uid == FEED_UID);
    let (input, output) = (scope::INPUT, scope::OUTPUT);
    let expected = [
        (
            "the microphone is in the list of devices",
            devices.contains(&microphone),
        ),
        (
            "the feed is not in the list of devices",
            !devices.contains(&feed),
        ),
        (
            "the microphone has its name",
            name.as_deref() == Ok(MICROPHONE_NAME),
        ),
        (
            "the rate is 48 kHz",
            rate == Ok(48_000_f64.to_ne_bytes().to_vec()),
        ),
        ("the feed is hidden", is(feed, device::IS_HIDDEN, GLOBAL, 1)),
        (
            "the microphone is not",
            is(microphone, device::IS_HIDDEN, GLOBAL, 0),
        ),
        (
            "it can be the default input",
            is(microphone, device::CAN_BE_DEFAULT, input, 1),
        ),
        (
            "it cannot be the default output",
            !is(microphone, device::CAN_BE_DEFAULT, output, 1),
        ),
        (
            "the feed cannot be the default",
            !is(feed, device::CAN_BE_DEFAULT, output, 1),
        ),
        ("and is not", !is_default),
        ("the microphone is virtual", is_virtual(microphone)),
        ("so is the feed", is_virtual(feed)),
        ("nothing can turn them down", !has_volume),
        (
            "the driver that runs is the one that is installed",
            quell_feed::state() == State::Ready,
        ),
        (
            "the microphone tells its delay",
            is(microphone, device::LATENCY, input, DELAY),
        ),
    ];
    for (what, is_so) in expected {
        println!("{} {what}", if is_so { "yes:" } else { "NO: " });
    }
    if expected.iter().all(|&(_, is_so)| is_so) {
        Ok(())
    } else {
        Err("Core Audio does not see the devices as they are meant".into())
    }
}

/// Shows all properties that an object has. Most are the same on every side.
fn show(object: u32, properties: &[&[(&str, u32)]]) {
    const SIDES: [(&str, u32); 3] = [
        ("global", GLOBAL),
        ("input", scope::INPUT),
        ("output", scope::OUTPUT),
    ];
    for &(name, selector) in properties.iter().copied().flatten() {
        let has_it = SIDES
            .into_iter()
            .filter(|&(_, scope)| has(object, selector, scope));
        let values: Vec<_> = has_it
            .map(|(side, scope)| {
                (
                    side,
                    value(object, selector, scope).unwrap_or_else(|error| error),
                )
            })
            .collect();
        match &values[..] {
            [(_, one), (_, two), (_, three)] if one == two && two == three => {
                println!("  {name}: {one}");
            }
            different => {
                for (side, value) in different {
                    println!("  {name} ({side}): {value}");
                }
            }
        }
    }
}

fn value(object: u32, selector: u32, scope: u32) -> Result<String> {
    // The sizes of the numbers, over and over: those of 8 bytes are floating-point numbers, those
    // of 4 are whole ones.
    let sizes: &[u32] = match selector {
        object::NAME
        | object::MODEL_NAME
        | object::MANUFACTURER
        | object::ELEMENT_NAME
        | object::ELEMENT_CATEGORY_NAME
        | object::ELEMENT_NUMBER_NAME
        | object::SERIAL_NUMBER
        | object::FIRMWARE_VERSION
        | device::CONFIGURATION_APPLICATION
        | device::UID
        | device::MODEL_UID
        | device::ICON => return text(object, selector, scope),
        device::SAMPLE_RATE | device::SAMPLE_RATES | ACTUAL_SAMPLE_RATE | BLOCK_SIZES => &[8],
        stream::VIRTUAL_FORMAT | stream::PHYSICAL_FORMAT => &[8, 4, 4, 4, 4, 4, 4, 4, 4],
        stream::VIRTUAL_FORMATS | stream::PHYSICAL_FORMATS => &[8, 4, 4, 4, 4, 4, 4, 4, 4, 8, 8],
        _ => &[4],
    };
    let bytes = bytes(object, selector, scope)?;
    let (mut words, mut rest) = (Vec::new(), &bytes[..]);
    for size in sizes.iter().cycle() {
        let word = if *size == 8 {
            let word = rest.split_first_chunk();
            word.map(|(&word, rest)| (f64::from_ne_bytes(word).to_string(), rest))
        } else {
            let word = rest.split_first_chunk();
            word.map(|(&word, rest)| (letters_or_number(u32::from_ne_bytes(word)), rest))
        };
        let Some((word, others)) = word else {
            break;
        };
        words.push(word);
        rest = others;
    }
    Ok(format!("[{}]", words.join(", ")))
}

/// Core Audio likes numbers that are four letters.
fn letters_or_number(number: u32) -> String {
    let letters = number.to_be_bytes();
    if letters.iter().all(|letter| (b' '..=b'~').contains(letter)) {
        format!("'{}'", letters.escape_ascii())
    } else {
        number.to_string()
    }
}
