use libc::{thread_time_constraint_policy, THREAD_TIME_CONSTRAINT_POLICY};
use mach2::mach_time::{mach_timebase_info, mach_timebase_info_data_t};
use std::mem::size_of;

/// The work comes back so often, needs so long at the most, and has to be done after so long, all
/// in nanoseconds.
const PERIOD: u64 = 10_000_000;
const WORK: u64 = 2_000_000;
const DEADLINE: u64 = 8_000_000;

/// Promise the scheduler to be done quickly, for which it keeps the time free.
pub fn raise() {
    let mut unit = mach_timebase_info_data_t { numer: 0, denom: 0 };
    // SAFETY: the structure is valid for the call.
    if unsafe { mach_timebase_info(&mut unit) } != 0 || unit.numer == 0 {
        return;
    }
    let ticks = |time: u64| (time * unit.denom as u64 / unit.numer as u64) as u32;
    let mut policy = thread_time_constraint_policy {
        period: ticks(PERIOD),
        computation: ticks(WORK),
        constraint: ticks(DEADLINE),
        preemptible: 1,
    };
    let count = size_of::<thread_time_constraint_policy>() / size_of::<libc::integer_t>();
    // SAFETY: the thread is the calling one, and the policy consists of `count` integers.
    unsafe {
        libc::thread_policy_set(
            libc::pthread_mach_thread_np(libc::pthread_self()),
            THREAD_TIME_CONSTRAINT_POLICY as libc::thread_policy_flavor_t,
            (&raw mut policy).cast(),
            count as libc::mach_msg_type_number_t,
        );
    }
}

pub fn lower() {
    // SAFETY: plain numbers, for the calling thread.
    unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
}
