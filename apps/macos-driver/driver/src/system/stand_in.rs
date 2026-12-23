//! Stands in for macOS on other systems, so that the driver can be tested there.
//!
//! Time and objects are kept per thread: every test runs in one of its own and has a world to
//! itself.

use crate::abi::{CfUuid, Uuid};
use crate::clock::Timebase;
use std::cell::Cell;
use std::ffi::{c_void, CStr};

thread_local! {
    static HOST_TIME: Cell<u64> = const { Cell::new(0) };
    static OBJECTS: Cell<usize> = const { Cell::new(0) };
}

/// The time that [`set_host_time`] has set.
pub fn host_time() -> u64 {
    HOST_TIME.get()
}

/// Moves the clock of this thread.
pub fn set_host_time(time: u64) {
    HOST_TIME.set(time);
}

/// That of Macs with Apple silicon: 24 million ticks per second.
pub fn timebase() -> Timebase {
    Timebase {
        numerator: 125,
        denominator: 3,
    }
}

pub fn log(_line: &CStr) {}

/// Tests are to show their panics themselves.
pub fn log_panics() {}

/// The bytes behind a pointer that stands for a CFUUID.
///
/// # Safety
/// `uuid` points to a [`Uuid`].
pub unsafe fn uuid(uuid: *const CfUuid) -> Uuid {
    // SAFETY: as the caller promises.
    unsafe { *uuid.cast() }
}

/// How many objects this thread has made and not released.
pub fn objects() -> usize {
    OBJECTS.get()
}

/// Stands for an object of CoreFoundation. All it has is a text.
#[derive(Debug)]
pub struct Object(*const String);

impl Object {
    pub fn text(text: &str) -> Option<Self> {
        OBJECTS.set(OBJECTS.get() + 1);
        Some(Self(Box::into_raw(Box::new(text.to_owned()))))
    }

    pub fn icon() -> Option<Self> {
        Self::text("file:///Icon.icns")
    }

    /// Whether the object is the same as the one at `other`.
    ///
    /// # Safety
    /// `other` came from [`Object::into_raw`] and was not released.
    pub unsafe fn equals(&self, other: *const c_void) -> bool {
        // SAFETY: `into_raw` hands out pointers to strings.
        self.as_str() == unsafe { &*other.cast::<String>() }
    }

    /// Hands the object over to somebody who will release it.
    pub fn into_raw(self) -> *const c_void {
        let object = self.0.cast();
        std::mem::forget(self);
        object
    }

    /// Takes back an object, to look at it and to release it.
    ///
    /// # Safety
    /// `object` came from [`Object::into_raw`] and was not taken back before.
    pub unsafe fn from_raw(object: *const c_void) -> Self {
        Self(object.cast())
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: the string lives as long as the object.
        unsafe { &*self.0 }
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        OBJECTS.set(OBJECTS.get() - 1);
        // SAFETY: the pointer came from a box, and this is the only owner.
        drop(unsafe { Box::from_raw(self.0.cast_mut()) });
    }
}
