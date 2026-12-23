//! The microphone on a Mac.

use crate::change::{self, Copy};
use crate::core_audio::{Device, Stream};
use crate::player::Player;
use crate::{Driver, Error, Render, State, FEED_MODEL, FEED_UID, MICROPHONE_UID};
use std::ffi::{c_char, c_int, c_void, OsStr};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};
use std::{fs, ptr, thread};

/// A block of the engine, 10 milliseconds. Whoever cleans the sound makes as much at a time.
const BLOCK: u32 = 480;

/// How long to wait for Core Audio after a change. If its server is started twice within ten
/// seconds, launchd makes it wait for the rest of them, and then it has to load all its drivers.
const PATIENCE: Duration = Duration::from_secs(25);

/// How long the other devices may take to come back after that.
const RETURN: Duration = Duration::from_secs(10);

/// Where macOS has the programs that the scripts use.
const PATH: &str = "PATH=/usr/bin:/bin:/usr/sbin:/sbin";

/// Runs a command as root, once an administrator has typed the password. The first argument is
/// what the person reads above it, the others are the words of the command. AppleScript itself
/// puts them in quotes, so nothing in the name of a folder can be mistaken for a command.
const ASK: &str = r#"
on run argv
    set shellCommand to ""
    repeat with i from 2 to (count of argv)
        set shellCommand to shellCommand & quoted form of (item i of argv) & " "
    end repeat
    do shell script shellCommand with prompt (item 1 of argv) with administrator privileges
end run
"#;

/// From the start of the Mac to the moment when Core Audio must have loaded its drivers.
const START: Duration = Duration::from_secs(60);

/// Seconds and microseconds, as the system counts them.
#[repr(C)]
#[derive(Default)]
struct Time {
    seconds: i64,
    microseconds: i32,
}

unsafe extern "C" {
    safe fn geteuid() -> u32;
    fn sysctlbyname(
        name: *const c_char,
        value: *mut c_void,
        size: *mut usize,
        new: *const c_void,
        new_size: usize,
    ) -> c_int;
}

pub fn loaded_driver() -> Option<Driver> {
    let model = Device::with_uid(FEED_UID)?.model();
    let version = model.and_then(|model| model.strip_prefix(FEED_MODEL).map(str::to_owned));
    Some(Driver { version })
}

/// Whether the Mac was started after the driver had been put into its place, so that Core Audio
/// must have seen it.
pub fn was_left_out() -> bool {
    let installed = fs::metadata(crate::place()).and_then(|metadata| metadata.modified());
    let (Ok(installed), Some(started)) = (installed, start_of_the_mac()) else {
        return false;
    };
    // Every Mac has something to play sound with. If there is nothing, Core Audio itself is only
    // just starting, for whatever reason.
    let is_core_audio_there = Device::default_output().is_some();
    installed < started && SystemTime::now() > started + START && is_core_audio_there
}

fn start_of_the_mac() -> Option<SystemTime> {
    let (mut time, mut size) = (Time::default(), size_of::<Time>());
    // SAFETY: the name ends with a zero, and the other pointers are valid for as many bytes as
    // stated, or null where nothing is to be set.
    let status = unsafe {
        let value = (&raw mut time).cast();
        sysctlbyname(c"kern.boottime".as_ptr(), value, &mut size, ptr::null(), 0)
    };
    let since_1970 = Duration::from_secs(u64::try_from(time.seconds).ok()?);
    (status == 0 && size == size_of::<Time>()).then(|| SystemTime::UNIX_EPOCH + since_1970)
}

pub fn is_in_use() -> bool {
    Device::with_uid(MICROPHONE_UID).is_some_and(Device::is_running_somewhere)
}

pub fn install(bundle: &Path) -> Result<(), Error> {
    let default_input = Device::default_input().and_then(Device::uid);
    let digest = change::digest(PATH, bundle).map_err(Error::Files)?;
    let copy = Copy::new(bundle).map_err(Error::Files)?;
    let prompt = "Quell wants to add its microphone to this Mac, so that other apps can use it.";
    let arguments = [copy.path().as_os_str(), OsStr::new(&digest)];
    run_as_root(change::INSTALL, &arguments, prompt)?;
    wait_until(|| crate::state() == State::Ready)?;
    keep_default_input(default_input);
    Ok(())
}

pub fn remove() -> Result<(), Error> {
    let defaults: [fn() -> Option<Device>; 2] = [Device::default_input, Device::default_output];
    let before = defaults.map(|default| default().is_some());
    run_as_root(
        change::REMOVE,
        &[],
        "Quell wants to remove its microphone from this Mac.",
    )?;
    wait_until(|| loaded_driver().is_none())?;
    // Just after its start, Core Audio does not know any devices yet, so ours has not gone alone.
    // The app is to find the others again. If ours was the only one, there are none.
    let start = Instant::now();
    let is_missing =
        |(default, was_there): (fn() -> Option<Device>, bool)| was_there && default().is_none();
    while defaults.into_iter().zip(before).any(is_missing) && start.elapsed() < RETURN {
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn run_as_root(script: &str, arguments: &[&OsStr], prompt: &str) -> Result<(), Error> {
    let command = change::command(PATH, script, arguments);
    let output = if geteuid() == 0 {
        Command::new(&command[0]).args(&command[1..]).output()
    } else {
        Command::new("/usr/bin/osascript")
            .args(["-e", ASK, prompt])
            .args(&command)
            .output()
    };
    let output = output.map_err(|error| Error::Refused(error.to_string()))?;
    let message = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        Ok(())
    } else if message.contains("(-128)") {
        // AppleScript's number for a person who pressed "Cancel".
        Err(Error::Canceled)
    } else {
        // AppleScript first says where in the script it has happened.
        let reason = message.split_once("execution error: ");
        let reason = reason.map_or(&*message, |(_, reason)| reason);
        Err(Error::Refused(reason.trim().to_owned()))
    }
}

fn wait_until(is_done: impl Fn() -> bool) -> Result<(), Error> {
    let start = Instant::now();
    while !is_done() {
        if start.elapsed() > PATIENCE {
            return Err(Error::NeedsRestart);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Should macOS take the new microphone for the default one, `old` becomes it again. All that the
/// person has asked for is that the microphone can be chosen.
fn keep_default_input(old: Option<String>) {
    let Some(old) = old.filter(|uid| uid != MICROPHONE_UID) else {
        return;
    };
    // The microphone may be there before macOS has made up its mind, and before the old one.
    for _ in 0..10 {
        let new = Device::default_input().and_then(Device::uid);
        if new.as_deref() == Some(MICROPHONE_UID) {
            if let Some(old) = Device::with_uid(&old) {
                old.make_default_input();
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[derive(Debug)]
pub struct Feed(Stream);

impl Feed {
    pub fn open(render: Render) -> Result<Self, Error> {
        let device = Device::with_uid(FEED_UID).ok_or(Error::NotInstalled)?;
        device.play(Player::new(render), BLOCK).map(Self)
    }

    pub fn is_running(&self) -> bool {
        self.0.is_running()
    }
}
