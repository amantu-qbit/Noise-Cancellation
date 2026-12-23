//! Priorities for threads.
//!
//! The threads that sound depends on work for a fraction of a millisecond a hundred times a second,
//! but they cannot wait: a busy computer that lets them run 20 ms late tears a hole into the sound.
//! Threads that work on files, on the other hand, can wait for everybody else.

#[cfg(target_os = "linux")]
#[path = "priority/linux.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "priority/macos.rs"]
mod system;
#[cfg(target_os = "windows")]
#[path = "priority/windows.rs"]
mod system;

/// Ask the system to run the current thread before others whenever it has something to do. If the
/// system declines, the sound is no worse than it would be without asking.
pub fn raise() {
    system::raise();
}

/// Ask the system to run the current thread only when nobody else has much to do.
pub fn lower() {
    system::lower();
}

#[cfg(test)]
mod tests {
    #[test]
    fn asking_never_hurts() {
        for ask in [super::raise, super::lower] {
            std::thread::spawn(ask).join().unwrap();
        }
    }
}
