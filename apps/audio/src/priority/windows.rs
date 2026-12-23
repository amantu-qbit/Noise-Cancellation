use windows::core::w;
use windows::Win32::System::Threading::{
    AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority,
    THREAD_PRIORITY_BELOW_NORMAL,
};

/// Enroll the thread with the service that Windows has for sound. It leaves when it ends.
pub fn raise() {
    let mut task = 0;
    // SAFETY: both arguments point to memory that is valid for the call, and the name ends with a
    // zero.
    let _ = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task) };
}

pub fn lower() {
    // SAFETY: the handle stands for the calling thread and needs no closing.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}
