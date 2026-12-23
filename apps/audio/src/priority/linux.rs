//! Whoever may do so chooses a real-time schedule. Everybody else asks RealtimeKit, a service that
//! desktops have for this purpose. It is asked for a high priority and not for a real-time one:
//! that would come with the condition that the system kills the app if a thread ever works for a
//! fifth of a second without a rest.

#[path = "linux/bus.rs"]
mod bus;

/// Below the threads of the sound server, which have to run first.
const REAL_TIME: i32 = 10;
/// The best that RealtimeKit gives by default.
const HIGH: i32 = -15;
/// Half way down.
const LOW: i32 = 10;

pub fn raise() {
    let schedule = libc::SCHED_RR | libc::SCHED_RESET_ON_FORK;
    // SAFETY: a structure of plain numbers, for which zero is a valid value.
    let mut parameters: libc::sched_param = unsafe { std::mem::zeroed() };
    parameters.sched_priority = REAL_TIME;
    // SAFETY: 0 stands for the calling thread, and the parameters live until the call returns.
    let status = unsafe { libc::sched_setscheduler(0, schedule, &parameters) };
    if status != 0 {
        let _ = bus::make_high_priority(std::process::id(), thread() as u64, HIGH);
    }
}

pub fn lower() {
    // SAFETY: plain numbers, which name the calling thread.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, thread() as libc::id_t, LOW) };
}

fn thread() -> libc::pid_t {
    // SAFETY: gettid has no preconditions and cannot fail.
    unsafe { libc::gettid() }
}
