//! What the driver needs from macOS: CoreFoundation, the clock and the log.

use crate::abi::{CfUuid, Uuid};
use crate::clock::Timebase;
use crate::BUNDLE_ID;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic;
use std::ptr::{self, NonNull};

/// `kCFStringEncodingUTF8`
const UTF8: u32 = 0x0800_0100;
/// `LOG_NOTICE`: the least important messages that macOS keeps.
const NOTICE: c_int = 5;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const c_void);
    fn CFEqual(one: *const c_void, other: *const c_void) -> u8;
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        is_external: u8,
    ) -> *const c_void;
    fn CFUUIDGetUUIDBytes(uuid: *const CfUuid) -> Uuid;
    fn CFBundleGetBundleWithIdentifier(identifier: *const c_void) -> *const c_void;
    fn CFBundleCopyResourceURL(
        bundle: *const c_void,
        name: *const c_void,
        extension: *const c_void,
        folder: *const c_void,
    ) -> *const c_void;
}

unsafe extern "C" {
    safe fn mach_absolute_time() -> u64;
    fn mach_timebase_info(timebase: *mut Timebase) -> c_int;
    fn syslog(priority: c_int, format: *const c_char, ...);
}

/// The time of the clock that Core Audio goes by.
pub fn host_time() -> u64 {
    mach_absolute_time()
}

pub fn timebase() -> Timebase {
    let mut timebase = Timebase {
        numerator: 1,
        denominator: 1,
    };
    // SAFETY: the function fills in the structure, which has the layout of `mach_timebase_info`.
    unsafe { mach_timebase_info(&mut timebase) };
    timebase
}

/// Puts a line into the system's log.
pub fn log(line: &CStr) {
    // SAFETY: both strings end with a zero, and the format takes one string.
    unsafe { syslog(NOTICE, c"%s".as_ptr(), line.as_ptr()) };
}

/// Lets the last words of the driver get into the log, should it ever end with a panic. The
/// report that macOS writes about a crash does not have them.
pub fn log_panics() {
    panic::set_hook(Box::new(|panic| {
        if let Ok(line) = CString::new(format!("Quell Microphone has failed: {panic}")) {
            log(&line);
        }
    }));
}

/// The bytes of a CFUUID.
///
/// # Safety
/// `uuid` is a CFUUID.
pub unsafe fn uuid(uuid: *const CfUuid) -> Uuid {
    // SAFETY: as the caller promises.
    unsafe { CFUUIDGetUUIDBytes(uuid) }
}

/// An object of CoreFoundation.
#[derive(Debug)]
pub struct Object(NonNull<c_void>);

impl Object {
    /// A CFString.
    pub fn text(text: &str) -> Option<Self> {
        let length = text.len() as isize;
        // SAFETY: the bytes are valid for the length of the text and are copied.
        let object =
            unsafe { CFStringCreateWithBytes(ptr::null(), text.as_ptr(), length, UTF8, 0) };
        NonNull::new(object.cast_mut()).map(Self)
    }

    /// The CFURL of the picture in the driver's bundle, if there is one.
    pub fn icon() -> Option<Self> {
        let (identifier, name) = (Self::text(BUNDLE_ID)?, Self::text("Icon.icns")?);
        // SAFETY: the identifier is a CFString. The bundle that comes back is not ours to release.
        let bundle = unsafe { CFBundleGetBundleWithIdentifier(identifier.0.as_ptr()) };
        if bundle.is_null() {
            return None;
        }
        // SAFETY: the bundle was just found and the name is a CFString. The rest may be null.
        let url =
            unsafe { CFBundleCopyResourceURL(bundle, name.0.as_ptr(), ptr::null(), ptr::null()) };
        NonNull::new(url.cast_mut()).map(Self)
    }

    /// Whether the object is the same as the one at `other`.
    ///
    /// # Safety
    /// `other` is an object of CoreFoundation.
    pub unsafe fn equals(&self, other: *const c_void) -> bool {
        // SAFETY: both are objects of CoreFoundation, the other one by the caller's promise.
        unsafe { CFEqual(self.0.as_ptr(), other) != 0 }
    }

    /// Hands the object over to somebody who will release it.
    pub fn into_raw(self) -> *const c_void {
        let object = self.0.as_ptr();
        std::mem::forget(self);
        object
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: the object is one that we made, and nobody else releases it.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}
