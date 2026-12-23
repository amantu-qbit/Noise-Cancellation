//! The driver as Core Audio sees it: a table of functions, and what stands behind them.
//!
//! Core Audio passes pointers that are valid for the call, or null. Every function checks for
//! null, for objects that do not exist and for room that is too small, because an error is worth
//! more than a crash of the process that other sound drivers may live in as well.
//!
//! The functions that run in every I/O cycle, from `get_zero_time_stamp` on, neither wait nor
//! allocate.

use crate::abi::{
    error, operation, value, Address, CfAllocator, CfDictionary, CfUuid, Client, Cycle, DriverRef,
    Factory, Host, Interface, ObjectId, Status, Uuid, DRIVER_INTERFACE, DRIVER_TYPE,
    UNKNOWN_INTERFACE,
};
use crate::clock::Clock;
use crate::objects::{Answer, Data, Device, Object, DEVICES};
use crate::ring::Ring;
use crate::{abi, system, DELAY};
use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::{ptr, slice};

static INTERFACE: Interface = Interface {
    reserved: 0,
    query_interface,
    add_ref,
    release,
    initialize,
    create_device,
    destroy_device,
    add_device_client,
    remove_device_client,
    perform_configuration_change,
    abort_configuration_change,
    has_property,
    is_property_settable,
    get_property_data_size,
    get_property_data,
    set_property_data,
    start_io,
    stop_io,
    get_zero_time_stamp,
    will_do_io_operation,
    begin_io_operation,
    do_io_operation,
    end_io_operation,
};

/// What the pointer that Core Audio holds leads to.
#[derive(Debug)]
#[repr(C)]
struct Driver {
    /// Comes first, because the pointer to the driver has to be one to this pointer as well.
    interface: &'static Interface,
    references: AtomicU32,
    clock: Clock,
    ring: Ring,
    /// How many clients have started each of the [`DEVICES`].
    clients: [AtomicU32; DEVICES.len()],
}

/// Makes the driver. `Info.plist` tells Core Audio to call this after it has loaded the bundle.
///
/// # Safety
/// `kind` is null or a CFUUID.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quell_microphone_create(
    _allocator: *const CfAllocator,
    kind: *const CfUuid,
) -> *mut c_void {
    // SAFETY: a CFUUID, as the caller promises.
    if kind.is_null() || unsafe { system::uuid(kind) } != DRIVER_TYPE {
        return ptr::null_mut();
    }
    // Never freed: the driver stays until its process ends. Should somebody count references
    // wrongly, there is still a driver to call.
    Box::into_raw(Box::new(Driver::new())).cast()
}

const _: Factory = quell_microphone_create;

impl Driver {
    fn new() -> Self {
        Self {
            interface: &INTERFACE,
            references: AtomicU32::new(1),
            clock: Clock::new(system::host_time(), system::timebase()),
            ring: Ring::new(),
            clients: Default::default(),
        }
    }

    fn property(&self, id: ObjectId, address: &Address) -> Result<Answer, Status> {
        let is_running = device(id).is_ok_and(|(index, _)| self.is_running(index));
        Object::with_id(id)?.property(address, is_running)
    }

    fn is_running(&self, index: usize) -> bool {
        self.clients[index].load(Ordering::Relaxed) > 0
    }

    /// Changes the number of a device's clients, unless `change` finds that it cannot be right.
    fn count(&self, id: ObjectId, change: Change) -> Result<(), Status> {
        let (index, _) = device(id)?;
        step(&self.clients[index], change)
            .map(drop)
            .ok_or(error::ILLEGAL_OPERATION)
    }
}

/// How a count changes, `None` if it cannot.
type Change = fn(u32) -> Option<u32>;
const ONE_MORE: Change = |count| count.checked_add(1);
const ONE_LESS: Change = |count| count.checked_sub(1);

/// Changes a count and returns the new one, `None` if it had to stay as it was.
fn step(count: &AtomicU32, change: Change) -> Option<u32> {
    let mut old = count.load(Ordering::Relaxed);
    loop {
        let new = change(old)?;
        match count.compare_exchange_weak(old, new, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(new),
            Err(changed) => old = changed,
        }
    }
}

/// The device with this number, and its place among the [`DEVICES`].
fn device(id: ObjectId) -> Result<(usize, &'static Device), Status> {
    DEVICES
        .iter()
        .enumerate()
        .find(|(_, device)| device.id == id)
        .ok_or(error::BAD_DEVICE)
}

/// A sample time of Core Audio as a whole number.
fn whole(time: f64) -> Result<i64, Status> {
    // Beyond this a floating-point number no longer tells every frame from the next.
    const LIMIT: f64 = (1_i64 << f64::MANTISSA_DIGITS) as f64;
    if time.abs() < LIMIT {
        Ok(time.round() as i64)
    } else {
        Err(error::ILLEGAL_OPERATION)
    }
}

/// Calls `function` with the driver that a pointer of Core Audio leads to.
///
/// # Safety
/// `driver` is null or came from [`quell_microphone_create`].
unsafe fn with(driver: DriverRef, function: impl FnOnce(&Driver) -> Result<(), Status>) -> Status {
    // SAFETY: drivers are never freed, and never changed through anything but atomics.
    match unsafe { driver.cast::<Driver>().as_ref() } {
        Some(driver) => function(driver).err().unwrap_or(error::NONE),
        None => error::BAD_OBJECT,
    }
}

/// Follows a pointer of Core Audio.
///
/// # Safety
/// `pointer` is null or valid while the call lasts.
unsafe fn read<'a, T>(pointer: *const T) -> Result<&'a T, Status> {
    // SAFETY: as the caller promises.
    unsafe { pointer.as_ref() }.ok_or(error::ILLEGAL_OPERATION)
}

/// Stores a result where Core Audio wants it.
///
/// # Safety
/// `pointer` is null or may be written to.
unsafe fn store<T>(pointer: *mut T, value: T) -> Result<(), Status> {
    if pointer.is_null() {
        return Err(error::ILLEGAL_OPERATION);
    }
    // SAFETY: not null, and otherwise as the caller promises.
    unsafe { pointer.write(value) };
    Ok(())
}

/// What a question is about beyond the address of the property.
#[derive(Clone, Copy)]
struct Qualifier {
    data: *const c_void,
    size: u32,
}

impl Qualifier {
    /// The qualifier as a list, which is empty if there is none.
    ///
    /// # Safety
    /// The data are null or numbers of 4 bytes, and `size` bytes long.
    unsafe fn numbers(&self) -> Result<&[u32], Status> {
        if self.size == 0 {
            return Ok(&[]);
        }
        if !self.size.is_multiple_of(size_of::<u32>() as u32) {
            return Err(error::BAD_PROPERTY_SIZE);
        }
        let numbers = self.data.cast::<u32>();
        if numbers.is_null() || !numbers.is_aligned() {
            return Err(error::ILLEGAL_OPERATION);
        }
        // SAFETY: neither null nor crooked, and otherwise as the caller promises.
        Ok(unsafe { slice::from_raw_parts(numbers, self.size as usize / size_of::<u32>()) })
    }

    /// The qualifier as an object of CoreFoundation.
    ///
    /// # Safety
    /// If the size is that of a pointer, the data are null or such a pointer.
    unsafe fn object(&self) -> Result<*const c_void, Status> {
        if self.size as usize != size_of::<*const c_void>() {
            return Err(error::BAD_PROPERTY_SIZE);
        }
        // SAFETY: as the caller promises.
        match *unsafe { read(self.data.cast::<*const c_void>()) }? {
            object if object.is_null() => Err(error::ILLEGAL_OPERATION),
            object => Ok(object),
        }
    }
}

impl Answer {
    /// The answer as numbers, `None` for one that is an object of CoreFoundation.
    ///
    /// # Safety
    /// The qualifier is of the kind that Apple's header demands for the property.
    unsafe fn data(self, qualifier: Qualifier) -> Result<Option<Data>, Status> {
        Ok(Some(match self {
            Self::Data(data) => data,
            Self::Text(_) | Self::Icon => return Ok(None),
            Self::Owned(class, objects) => {
                // SAFETY: the qualifier is a list of classes.
                let classes = unsafe { qualifier.numbers() }?;
                let is_wanted = classes.is_empty()
                    || classes.contains(&class)
                    || classes.contains(&abi::class::OBJECT);
                Data::list(if is_wanted { objects } else { &[] })
            }
            Self::DeviceWithUid => {
                // SAFETY: the qualifier is a CFString.
                let uid = unsafe { qualifier.object() }?;
                let found = DEVICES.iter().find(|device| {
                    system::Object::text(device.uid)
                        // SAFETY: as above.
                        .is_some_and(|text| unsafe { text.equals(uid) })
                });
                Data::one(found.map_or(value::NO_OBJECT, |device| device.id))
            }
        }))
    }
}

/// How large a CFString or a CFURL is as the value of a property.
const POINTER_SIZE: usize = size_of::<*const c_void>();

unsafe extern "C" fn query_interface(
    driver: *mut c_void,
    interface: Uuid,
    found: *mut *mut c_void,
) -> i32 {
    // SAFETY: `found` is null or may be written to.
    if driver.is_null() || unsafe { store(found, ptr::null_mut()) }.is_err() {
        return error::NO_POINTER;
    }
    if ![UNKNOWN_INTERFACE, DRIVER_INTERFACE].contains(&interface) {
        return error::NO_INTERFACE;
    }
    // SAFETY: the pointer is that of a driver, and `found` was written to before.
    unsafe {
        add_ref(driver);
        found.write(driver);
    }
    error::NONE
}

unsafe extern "C" fn add_ref(driver: *mut c_void) -> u32 {
    // SAFETY: the pointer is null or that of a driver.
    let driver = unsafe { driver.cast::<Driver>().as_ref() };
    driver
        .and_then(|driver| step(&driver.references, ONE_MORE))
        .unwrap_or(0)
}

unsafe extern "C" fn release(driver: *mut c_void) -> u32 {
    // SAFETY: the pointer is null or that of a driver.
    let driver = unsafe { driver.cast::<Driver>().as_ref() };
    driver
        .and_then(|driver| step(&driver.references, ONE_LESS))
        .unwrap_or(0)
}

unsafe extern "C" fn initialize(driver: DriverRef, _host: *const Host) -> Status {
    const LINE: &str = concat!(
        "Quell Microphone ",
        env!("CARGO_PKG_VERSION"),
        " is loaded\0"
    );
    // SAFETY: the pointer is null or that of a driver.
    unsafe {
        with(driver, |_| {
            system::log_panics();
            // The first thing to look for on a Mac where the microphone does not appear.
            system::log(CStr::from_bytes_with_nul(LINE.as_bytes()).unwrap_or_default());
            Ok(())
        })
    }
}

/// Only for drivers that build devices from the parts of others.
unsafe extern "C" fn create_device(
    _driver: DriverRef,
    _description: *const CfDictionary,
    _client: *const Client,
    _device: *mut ObjectId,
) -> Status {
    error::UNSUPPORTED_OPERATION
}

/// Only for drivers that build devices from the parts of others.
unsafe extern "C" fn destroy_device(_driver: DriverRef, _device: ObjectId) -> Status {
    error::UNSUPPORTED_OPERATION
}

unsafe extern "C" fn add_device_client(
    driver: DriverRef,
    id: ObjectId,
    _client: *const Client,
) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe { with(driver, |_| device(id).map(drop)) }
}

unsafe extern "C" fn remove_device_client(
    driver: DriverRef,
    id: ObjectId,
    _client: *const Client,
) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe { with(driver, |_| device(id).map(drop)) }
}

/// Core Audio calls this for changes that the driver has asked for, and it never does.
unsafe extern "C" fn perform_configuration_change(
    driver: DriverRef,
    id: ObjectId,
    _action: u64,
    _info: *mut c_void,
) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe {
        with(driver, |_| {
            device(id).and(Err(error::UNSUPPORTED_OPERATION))
        })
    }
}

/// Core Audio calls this for changes that the driver has asked for, and it never does.
unsafe extern "C" fn abort_configuration_change(
    driver: DriverRef,
    id: ObjectId,
    _action: u64,
    _info: *mut c_void,
) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe {
        with(driver, |_| {
            device(id).and(Err(error::UNSUPPORTED_OPERATION))
        })
    }
}

unsafe extern "C" fn has_property(
    driver: DriverRef,
    object: ObjectId,
    _process: i32,
    address: *const Address,
) -> u8 {
    // SAFETY: the pointers are null or valid while the call lasts.
    let status = unsafe {
        with(driver, |driver| {
            driver.property(object, read(address)?).map(drop)
        })
    };
    (status == error::NONE).into()
}

unsafe extern "C" fn is_property_settable(
    driver: DriverRef,
    object: ObjectId,
    _process: i32,
    address: *const Address,
    settable: *mut u8,
) -> Status {
    // SAFETY: the pointers are null or valid while the call lasts.
    unsafe {
        with(driver, |driver| {
            let address = read(address)?;
            driver.property(object, address)?;
            store(
                settable,
                Object::with_id(object)?
                    .is_settable(address.selector)
                    .into(),
            )
        })
    }
}

unsafe extern "C" fn get_property_data_size(
    driver: DriverRef,
    object: ObjectId,
    _process: i32,
    address: *const Address,
    qualifier_size: u32,
    qualifier: *const c_void,
    size: *mut u32,
) -> Status {
    let qualifier = Qualifier {
        data: qualifier,
        size: qualifier_size,
    };
    // SAFETY: the pointers are null or valid while the call lasts.
    unsafe {
        with(driver, |driver| {
            let answer = driver.property(object, read(address)?)?;
            let data = answer.data(qualifier)?;
            store(
                size,
                data.map_or(POINTER_SIZE, |data| data.bytes().len()) as u32,
            )
        })
    }
}

unsafe extern "C" fn get_property_data(
    driver: DriverRef,
    object: ObjectId,
    _process: i32,
    address: *const Address,
    qualifier_size: u32,
    qualifier: *const c_void,
    room: u32,
    size: *mut u32,
    data: *mut c_void,
) -> Status {
    let qualifier = Qualifier {
        data: qualifier,
        size: qualifier_size,
    };
    let room = room as usize;
    // SAFETY: the pointers are null or valid while the call lasts, `data` for `room` bytes.
    unsafe {
        with(driver, |driver| {
            let answer = driver.property(object, read(address)?)?;
            if size.is_null() || data.is_null() {
                return Err(error::ILLEGAL_OPERATION);
            }
            if let Some(numbers) = answer.data(qualifier)? {
                let bytes = numbers.that_fits(room)?;
                ptr::copy_nonoverlapping(bytes.as_ptr(), data.cast(), bytes.len());
                return store(size, bytes.len() as u32);
            }
            if room < POINTER_SIZE {
                return Err(error::BAD_PROPERTY_SIZE);
            }
            let object = match answer {
                Answer::Text(text) => system::Object::text(text),
                _ => system::Object::icon(),
            };
            let object = object.ok_or(error::ILLEGAL_OPERATION)?;
            data.cast::<*const c_void>()
                .write_unaligned(object.into_raw());
            store(size, POINTER_SIZE as u32)
        })
    }
}

unsafe extern "C" fn set_property_data(
    driver: DriverRef,
    object: ObjectId,
    _process: i32,
    address: *const Address,
    _qualifier_size: u32,
    _qualifier: *const c_void,
    size: u32,
    data: *const c_void,
) -> Status {
    // SAFETY: the pointers are null or valid while the call lasts, `data` for `size` bytes.
    unsafe {
        with(driver, |driver| {
            let address = read(address)?;
            let answer = driver.property(object, address)?;
            let Answer::Data(current) = answer else {
                return Err(error::UNSUPPORTED_OPERATION);
            };
            if !Object::with_id(object)?.is_settable(address.selector) {
                return Err(error::UNSUPPORTED_OPERATION);
            }
            if data.is_null() {
                return Err(error::ILLEGAL_OPERATION);
            }
            if size as usize != current.bytes().len() {
                return Err(error::BAD_PROPERTY_SIZE);
            }
            // There is one rate and one format, so all that can be set is what there is already.
            match slice::from_raw_parts(data.cast::<u8>(), size as usize) == current.bytes() {
                true => Ok(()),
                false => Err(error::UNSUPPORTED_FORMAT),
            }
        })
    }
}

unsafe extern "C" fn start_io(driver: DriverRef, device: ObjectId, _client: u32) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe { with(driver, |driver| driver.count(device, ONE_MORE)) }
}

unsafe extern "C" fn stop_io(driver: DriverRef, device: ObjectId, _client: u32) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe { with(driver, |driver| driver.count(device, ONE_LESS)) }
}

unsafe extern "C" fn get_zero_time_stamp(
    driver: DriverRef,
    id: ObjectId,
    _client: u32,
    sample_time: *mut f64,
    host_time: *mut u64,
    seed: *mut u64,
) -> Status {
    // SAFETY: the pointers are null or valid while the call lasts.
    unsafe {
        with(driver, |driver| {
            device(id)?;
            let (samples, ticks) = driver.clock.zero_time_stamp(system::host_time());
            store(sample_time, samples as f64)?;
            store(host_time, ticks)?;
            // Another number would mean that the clock has started over. It never does.
            store(seed, 1)
        })
    }
}

unsafe extern "C" fn will_do_io_operation(
    driver: DriverRef,
    id: ObjectId,
    _client: u32,
    operation: u32,
    will_do: *mut u8,
    in_place: *mut u8,
) -> Status {
    // SAFETY: the pointers are null or valid while the call lasts.
    unsafe {
        with(driver, |_| {
            let (_, device) = device(id)?;
            store(will_do, (operation == device.operation).into())?;
            store(in_place, 1)
        })
    }
}

unsafe extern "C" fn begin_io_operation(
    driver: DriverRef,
    id: ObjectId,
    _client: u32,
    _operation: u32,
    _frames: u32,
    _cycle: *const Cycle,
) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe { with(driver, |_| device(id).map(drop)) }
}

unsafe extern "C" fn do_io_operation(
    driver: DriverRef,
    id: ObjectId,
    stream: ObjectId,
    _client: u32,
    operation: u32,
    frames: u32,
    cycle: *const Cycle,
    main: *mut c_void,
    _secondary: *mut c_void,
) -> Status {
    let (samples, frames) = (main.cast::<f32>(), frames as usize);
    // SAFETY: the pointers are null or valid while the call lasts, `main` for as many samples as
    // there are frames, since the only stream has one channel.
    unsafe {
        with(driver, |driver| {
            let (_, device) = device(id)?;
            if stream != device.stream {
                return Err(error::BAD_STREAM);
            }
            if operation != device.operation {
                return Err(error::UNSUPPORTED_OPERATION);
            }
            let cycle = read(cycle)?;
            if samples.is_null() || !samples.is_aligned() {
                return Err(error::ILLEGAL_OPERATION);
            }
            if operation == operation::READ_INPUT {
                let start = whole(cycle.input_time.sample_time)? - i64::from(DELAY);
                let samples = slice::from_raw_parts_mut(samples, frames);
                driver.ring.read(start, samples);
            } else {
                let start = whole(cycle.output_time.sample_time)?;
                let samples = slice::from_raw_parts(samples, frames);
                driver.ring.write(start, samples);
            }
            Ok(())
        })
    }
}

unsafe extern "C" fn end_io_operation(
    driver: DriverRef,
    id: ObjectId,
    _client: u32,
    _operation: u32,
    _frames: u32,
    _cycle: *const Cycle,
) -> Status {
    // SAFETY: the pointer is null or that of a driver.
    unsafe { with(driver, |_| device(id).map(drop)) }
}
