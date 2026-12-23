//! Plays Core Audio's server: calls the driver through its table of functions only, in the order
//! in which `coreaudiod` does it.

// Every test file has this module to itself, and none uses all of it.
#![allow(dead_code)]

use quell_microphone::abi::*;
use quell_microphone::{quell_microphone_create, system};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr;

#[cfg(target_os = "macos")]
mod foundation {
    //! CoreFoundation, as far as the server needs it.

    use quell_microphone::abi::{CfUuid, Uuid};
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
        fn CFStringGetCString(
            text: *const c_void,
            buffer: *mut c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
        fn CFUUIDCreateFromUUIDBytes(allocator: *const c_void, bytes: Uuid) -> *const CfUuid;
    }

    pub fn with_uuid<R>(uuid: Uuid, function: impl FnOnce(*const CfUuid) -> R) -> R {
        // SAFETY: the default allocator may be null, and the object is released after its use.
        unsafe {
            let uuid = CFUUIDCreateFromUUIDBytes(ptr::null(), uuid);
            let result = function(uuid);
            CFRelease(uuid.cast());
            result
        }
    }

    /// Reads a CFString and releases it.
    ///
    /// # Safety
    /// `text` is a CFString that belongs to the caller.
    pub unsafe fn take_text(text: *const c_void) -> String {
        let mut buffer = [0; 256];
        // SAFETY: the buffer is as large as stated, and the string is released once.
        unsafe {
            let is_whole = CFStringGetCString(text, buffer.as_mut_ptr(), 256, 0x0800_0100);
            CFRelease(text);
            assert_ne!(is_whole, 0, "not a CFString, or a very long one");
            CStr::from_ptr(buffer.as_ptr())
                .to_str()
                .expect("UTF-8")
                .to_owned()
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod foundation {
    //! The stand-ins for objects of CoreFoundation, seen from the server's side.

    use quell_microphone::abi::{CfUuid, Uuid};
    use quell_microphone::system::Object;
    use std::ffi::c_void;

    pub fn with_uuid<R>(uuid: Uuid, function: impl FnOnce(*const CfUuid) -> R) -> R {
        function(ptr_to(&uuid))
    }

    fn ptr_to(uuid: &Uuid) -> *const CfUuid {
        std::ptr::from_ref(uuid).cast()
    }

    /// Reads a text and releases it.
    ///
    /// # Safety
    /// `text` came from the driver and belongs to the caller.
    pub unsafe fn take_text(text: *const c_void) -> String {
        // SAFETY: as the caller promises.
        unsafe { Object::from_raw(text) }.as_str().to_owned()
    }
}

pub use foundation::{take_text, with_uuid};

/// What a question is about beyond the address: a pointer to it and its size.
#[derive(Clone, Copy)]
pub struct Qualifier {
    pub data: *const c_void,
    pub size: u32,
}

impl Qualifier {
    pub const NONE: Self = Self {
        data: ptr::null(),
        size: 0,
    };

    pub fn of<T>(items: &[T]) -> Self {
        Self {
            data: items.as_ptr().cast(),
            size: size_of_val(items) as u32,
        }
    }
}

pub fn global(selector: u32) -> Address {
    Address {
        selector,
        scope: scope::GLOBAL,
        element: element::MAIN,
    }
}

/// Core Audio's server, which has loaded the driver.
pub struct Server {
    pub driver: DriverRef,
    pub microphone: ObjectId,
    pub feed: ObjectId,
}

// SAFETY: Core Audio calls the driver from many threads at once, so the tests may as well.
unsafe impl Sync for Server {}

impl Server {
    pub fn start() -> Self {
        let plug_in = with_uuid(DRIVER_TYPE, |kind| {
            // SAFETY: the factory may be called with any CFUUID.
            unsafe { quell_microphone_create(ptr::null(), kind) }
        });
        assert!(!plug_in.is_null());
        // The factory returns an object that is only known to have the first three functions.
        let mut driver = ptr::null_mut();
        // SAFETY: the pointer is one to a pointer to the table of functions.
        let driver = unsafe {
            let table = *plug_in.cast::<*const Interface>();
            assert_eq!(
                ((*table).query_interface)(plug_in, DRIVER_INTERFACE, &mut driver),
                0
            );
            assert_eq!(((*table).release)(plug_in), 1);
            driver.cast()
        };
        let mut server = Self {
            driver,
            microphone: 0,
            feed: 0,
        };
        // SAFETY: the driver is a valid one. It has no use for its host.
        let status = unsafe { (server.table().initialize)(driver, ptr::dangling()) };
        assert_eq!(status, 0);

        let devices = server.list::<ObjectId>(value::PLUG_IN_OBJECT, global(plug_in::DEVICES));
        for device in devices.expect("a list of devices") {
            match server
                .text(device, global(device::UID))
                .expect("a UID")
                .as_str()
            {
                quell_microphone::MICROPHONE_UID => server.microphone = device,
                quell_microphone::FEED_UID => server.feed = device,
                other => panic!("nobody knows the device {other}"),
            }
        }
        assert!(server.microphone != 0 && server.feed != 0);
        server
    }

    pub fn table(&self) -> &Interface {
        // SAFETY: the driver never goes away.
        unsafe { &**self.driver }
    }

    pub fn has(&self, object: ObjectId, address: Address) -> bool {
        // SAFETY: all pointers are valid.
        match unsafe { (self.table().has_property)(self.driver, object, 0, &address) } {
            0 => false,
            1 => true,
            other => panic!("{other} is no Boolean"),
        }
    }

    pub fn is_settable(&self, object: ObjectId, address: Address) -> Result<bool, Status> {
        let mut settable = u8::MAX;
        // SAFETY: all pointers are valid.
        let status = unsafe {
            (self.table().is_property_settable)(self.driver, object, 0, &address, &mut settable)
        };
        check(status).map(|()| settable == 1)
    }

    pub fn size(
        &self,
        object: ObjectId,
        address: Address,
        qualifier: Qualifier,
    ) -> Result<usize, Status> {
        let mut size = u32::MAX;
        // SAFETY: all pointers are valid.
        let status = unsafe {
            (self.table().get_property_data_size)(
                self.driver,
                object,
                0,
                &address,
                qualifier.size,
                qualifier.data,
                &mut size,
            )
        };
        check(status).map(|()| size as usize)
    }

    /// Has the driver put a property into `room` and returns how many bytes it has used.
    pub fn get(
        &self,
        object: ObjectId,
        address: Address,
        qualifier: Qualifier,
        room: &mut [MaybeUninit<u8>],
    ) -> Result<usize, Status> {
        let mut size = u32::MAX;
        // SAFETY: all pointers are valid, the last one for the size given.
        let status = unsafe {
            (self.table().get_property_data)(
                self.driver,
                object,
                0,
                &address,
                qualifier.size,
                qualifier.data,
                room.len() as u32,
                &mut size,
                room.as_mut_ptr().cast(),
            )
        };
        check(status).map(|()| size as usize)
    }

    /// A property that is a single value.
    pub fn value<T: Copy>(&self, object: ObjectId, address: Address) -> Result<T, Status> {
        self.value_for(object, address, Qualifier::NONE)
    }

    pub fn value_for<T: Copy>(
        &self,
        object: ObjectId,
        address: Address,
        qualifier: Qualifier,
    ) -> Result<T, Status> {
        let mut value = MaybeUninit::<T>::uninit();
        // SAFETY: bytes that need not be set may stand for any memory.
        let room =
            unsafe { std::slice::from_raw_parts_mut(value.as_mut_ptr().cast(), size_of::<T>()) };
        let size = self.get(object, address, qualifier, room)?;
        assert_eq!(size, size_of::<T>(), "size of {address:?}");
        // SAFETY: the driver has filled all of it. The callers ask for the type of the property.
        Ok(unsafe { value.assume_init() })
    }

    /// A property that is a list.
    pub fn list<T: Copy>(&self, object: ObjectId, address: Address) -> Result<Vec<T>, Status> {
        self.list_for(object, address, Qualifier::NONE)
    }

    pub fn list_for<T: Copy>(
        &self,
        object: ObjectId,
        address: Address,
        qualifier: Qualifier,
    ) -> Result<Vec<T>, Status> {
        let mut list = Vec::<T>::with_capacity(8);
        // SAFETY: as in `value_for`.
        let room =
            unsafe { std::slice::from_raw_parts_mut(list.as_mut_ptr().cast(), 8 * size_of::<T>()) };
        let size = self.get(object, address, qualifier, room)?;
        assert_eq!(size % size_of::<T>(), 0, "size of {address:?}");
        assert_eq!(self.size(object, address, qualifier), Ok(size));
        // SAFETY: the driver has filled so many items.
        unsafe { list.set_len(size / size_of::<T>()) };
        Ok(list)
    }

    /// A property that is a CFString or a CFURL.
    pub fn text(&self, object: ObjectId, address: Address) -> Result<String, Status> {
        let text = self.value::<*const c_void>(object, address)?;
        assert!(!text.is_null());
        // SAFETY: what the driver returns belongs to the caller.
        Ok(unsafe { take_text(text) })
    }

    pub fn set<T>(&self, object: ObjectId, address: Address, value: &T) -> Result<(), Status> {
        // SAFETY: all pointers are valid, the last one for the size given.
        check(unsafe {
            (self.table().set_property_data)(
                self.driver,
                object,
                0,
                &address,
                0,
                ptr::null(),
                size_of::<T>() as u32,
                ptr::from_ref(value).cast(),
            )
        })
    }

    /// The number of the device with a UID, asked for the way that Core Audio does it.
    pub fn device_with_uid(&self, uid: &str) -> Result<ObjectId, Status> {
        let text = system::Object::text(uid).expect("a text").into_raw();
        let address = global(plug_in::DEVICE_WITH_UID);
        let device = self.value_for(
            value::PLUG_IN_OBJECT,
            address,
            Qualifier::of(std::slice::from_ref(&text)),
        );
        // SAFETY: the text is still ours.
        unsafe { take_text(text) };
        device
    }

    pub fn start_io(&self, device: ObjectId, client: u32) -> Result<(), Status> {
        // SAFETY: the driver is a valid one.
        check(unsafe { (self.table().start_io)(self.driver, device, client) })
    }

    pub fn stop_io(&self, device: ObjectId, client: u32) -> Result<(), Status> {
        // SAFETY: the driver is a valid one.
        check(unsafe { (self.table().stop_io)(self.driver, device, client) })
    }

    /// The last zero time stamp: sample time, host time and seed.
    pub fn zero_time_stamp(&self, device: ObjectId) -> Result<(f64, u64, u64), Status> {
        let (mut sample_time, mut host_time, mut seed) = (-1.0, 0, 0);
        // SAFETY: all pointers are valid.
        check(unsafe {
            (self.table().get_zero_time_stamp)(
                self.driver,
                device,
                1,
                &mut sample_time,
                &mut host_time,
                &mut seed,
            )
        })?;
        Ok((sample_time, host_time, seed))
    }

    /// Whether the driver takes part in a phase of the I/O cycle, and whether it does so in place.
    pub fn will_do(&self, device: ObjectId, operation: u32) -> Result<(bool, bool), Status> {
        let (mut will_do, mut in_place) = (u8::MAX, u8::MAX);
        // SAFETY: all pointers are valid.
        check(unsafe {
            (self.table().will_do_io_operation)(
                self.driver,
                device,
                1,
                operation,
                &mut will_do,
                &mut in_place,
            )
        })?;
        assert!(will_do <= 1 && in_place <= 1);
        Ok((will_do == 1, in_place == 1))
    }

    /// A phase of an I/O cycle from beginning to end.
    pub fn operate(
        &self,
        (device, stream): (ObjectId, ObjectId),
        client: u32,
        operation: u32,
        cycle: &Cycle,
        samples: &mut [f32],
    ) -> Result<(), Status> {
        let (table, driver, frames) = (self.table(), self.driver, samples.len() as u32);
        let main = samples.as_mut_ptr().cast();
        // SAFETY: all pointers are valid, and there are as many samples as frames.
        unsafe {
            check((table.begin_io_operation)(
                driver, device, client, operation, frames, cycle,
            ))?;
            check((table.do_io_operation)(
                driver,
                device,
                stream,
                client,
                operation,
                frames,
                cycle,
                main,
                ptr::null_mut(),
            ))?;
            check((table.end_io_operation)(
                driver, device, client, operation, frames, cycle,
            ))
        }
    }
}

pub fn check(status: Status) -> Result<(), Status> {
    if status == error::NONE {
        Ok(())
    } else {
        Err(status)
    }
}
