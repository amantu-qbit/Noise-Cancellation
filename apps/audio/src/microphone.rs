//! The microphone that other apps pick. What is played to it is what they record.

use crate::sound::{Begin, Lost, Sound, Stream, Supply};
use crate::state::{Devices, Microphone, Problem};
use std::sync::Arc;

// What does not depend on the system is tested on all of them.
#[cfg(any(target_os = "windows", test))]
mod cable;
#[cfg(any(target_os = "macos", test))]
mod driver;
#[cfg(target_os = "linux")]
mod server;

#[cfg(target_os = "windows")]
use cable::Cable as System;
#[cfg(target_os = "macos")]
use driver::Driver as System;
#[cfg(target_os = "linux")]
use server::Modules as System;

/// The way in which a system gets a microphone that is none. Every call may take as long as a
/// person takes to type a password.
pub trait VirtualMicrophone: Send + Sync {
    /// See whether it is there, and put right what can be put right without asking anybody.
    /// `devices` are the devices that there are; those that belong to the microphone are taken out
    /// of the lists.
    fn check(&self, devices: &mut Devices) -> Microphone;

    /// The id of the input that others record from, if it was there at the last check.
    fn input(&self) -> Option<String>;

    /// Whether an app records from it right now, as in [`Sound::is_recorded`].
    fn is_used(&self) -> bool;

    /// Begin to play to it, just as in [`Sound::play`].
    fn play(&self, begin: Begin<u32, Box<dyn Supply>>, lost: Lost) -> Result<Stream, Problem>;

    /// Make it, or take it away, because the person wants so.
    fn install(&self) -> Result<(), Problem>;
    fn remove(&self) -> Result<(), Problem>;

    /// The app ends: leave nothing behind that is of no use without it.
    fn close(&self) {}
}

/// The microphone of this system. `sound` is what plays to it, where it is a device like others.
pub fn system(sound: Arc<dyn Sound>) -> Arc<dyn VirtualMicrophone> {
    Arc::new(System::new(sound))
}
