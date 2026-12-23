//! Tries out the Quell microphone on a Mac, step by step, and says what it sees:
//!
//! ```text
//! quell-check install <bundle>    installs the driver, or replaces it, and waits for its devices
//! quell-check list                shows what Core Audio tells about them
//! quell-check sound               plays into the feed and records from the microphone
//! quell-check remove              removes the driver again
//! ```
//!
//! Every command ends with "passed" or with "FAILED" and the reason.

#[cfg(target_os = "macos")]
mod call;
#[cfg(target_os = "macos")]
mod core_audio;
#[cfg(target_os = "macos")]
mod devices;
#[cfg(any(target_os = "macos", test))]
mod signal;
#[cfg(target_os = "macos")]
mod sound;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;

    core_audio::use_own_thread();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments[..] {
        ["install", bundle] => devices::install(bundle.as_ref()),
        ["list"] => devices::list(),
        ["sound"] => sound::check(),
        // What "sound" runs to have other apps that record.
        ["listen", frames, seconds] => sound::listen(frames, seconds),
        ["call"] => sound::call(),
        ["remove"] => devices::remove(),
        _ => Err("usage: quell-check install <bundle> | list | sound | remove".into()),
    };
    match result {
        Ok(()) => {
            println!("passed");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            println!("FAILED: {reason}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("The Quell microphone is for Macs only.");
    std::process::exit(2);
}
