//! The functions of Core Audio, as thin as possible: this program is to see what they do.

use objc2_core_audio::{
    kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, AudioDeviceCreateIOProcID,
    AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart, AudioDeviceStop,
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectHasProperty,
    AudioObjectID, AudioObjectPropertyAddress, AudioObjectSetPropertyData,
};
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::{CFRetained, CFString, CFType};
use quell_microphone::abi::code;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{slice, thread};

pub type Result<T> = std::result::Result<T, String>;

/// The object that stands for all of Core Audio.
pub const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;
pub const GLOBAL: u32 = kAudioObjectPropertyScopeGlobal;

/// Core Audio wants to tell about changes on the main thread. Ours does not listen, so it gets a
/// thread of its own.
pub fn use_own_thread() {
    // `kAudioHardwarePropertyRunLoop`
    let _ = set(SYSTEM, code(b"rnlp"), &ptr::null::<c_void>());
}

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

pub fn has(object: AudioObjectID, selector: u32, scope: u32) -> bool {
    // SAFETY: the address is a valid one.
    unsafe { AudioObjectHasProperty(object, NonNull::from(&address(selector, scope))) }
}

/// The bytes of a property.
pub fn bytes(object: AudioObjectID, selector: u32, scope: u32) -> Result<Vec<u8>> {
    let address = address(selector, scope);
    let (address, mut size) = (NonNull::from(&address), 0_u32);
    // SAFETY: all pointers are valid.
    let status = unsafe {
        let size = NonNull::from(&mut size);
        AudioObjectGetPropertyDataSize(object, address, 0, ptr::null(), size)
    };
    done("AudioObjectGetPropertyDataSize", status)?;
    // One byte more, for a pointer that is not dangling if there is nothing to get.
    let mut bytes = vec![0_u8; size as usize + 1];
    // SAFETY: all pointers are valid, and the last one for `size` bytes.
    let status = unsafe {
        let data = NonNull::from(&mut bytes[..]).cast();
        AudioObjectGetPropertyData(
            object,
            address,
            0,
            ptr::null(),
            NonNull::from(&mut size),
            data,
        )
    };
    done("AudioObjectGetPropertyData", status)?;
    bytes.truncate(size as usize);
    Ok(bytes)
}

/// A property that consists of numbers of 32 bits.
pub fn numbers(object: AudioObjectID, selector: u32, scope: u32) -> Result<Vec<u32>> {
    let bytes = bytes(object, selector, scope)?;
    Ok(bytes
        .as_chunks()
        .0
        .iter()
        .map(|&number| u32::from_ne_bytes(number))
        .collect())
}

pub fn number(object: AudioObjectID, selector: u32, scope: u32) -> Result<u32> {
    match numbers(object, selector, scope)?[..] {
        [number] => Ok(number),
        ref others => Err(format!("{others:?} is not one number")),
    }
}

/// A property that is a CFString or another object that can be shown.
pub fn text(object: AudioObjectID, selector: u32, scope: u32) -> Result<String> {
    let bytes = bytes(object, selector, scope)?;
    let pointer = bytes
        .try_into()
        .map(usize::from_ne_bytes)
        .map_err(|_| "no pointer")?;
    let object = NonNull::new(pointer as *mut CFType).ok_or("null")?;
    // SAFETY: the callers ask for properties that are objects, which are ours to release.
    let object = unsafe { CFRetained::from_raw(object) };
    Ok(match object.downcast_ref::<CFString>() {
        Some(text) => text.to_string(),
        None => format!("{object:?}"),
    })
}

pub fn set<T>(object: AudioObjectID, selector: u32, value: &T) -> Result<()> {
    let (address, size) = (address(selector, GLOBAL), size_of::<T>() as u32);
    // SAFETY: all pointers are valid, and the last one for as many bytes as stated.
    done("AudioObjectSetPropertyData", unsafe {
        let (address, value) = (NonNull::from(&address), NonNull::from(value).cast());
        AudioObjectSetPropertyData(object, address, 0, ptr::null(), size, value)
    })
}

/// The number of the device with this UID, hidden or not.
pub fn device(uid: &str) -> Result<AudioObjectID> {
    let address = address(kAudioHardwarePropertyTranslateUIDToDevice, GLOBAL);
    let text = CFString::from_str(uid);
    let text: *const CFString = &*text;
    let (mut device, mut size) = (0, size_of::<AudioObjectID>() as u32);
    // SAFETY: all pointers are valid, and the last one for `size` bytes.
    let status = unsafe {
        AudioObjectGetPropertyData(
            SYSTEM,
            NonNull::from(&address),
            size_of_val(&text) as u32,
            (&raw const text).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut device).cast(),
        )
    };
    done("AudioObjectGetPropertyData", status)?;
    if device == 0 {
        return Err(format!("Core Audio does not know a device {uid:?}"));
    }
    Ok(device)
}

pub fn done(function: &str, status: i32) -> Result<()> {
    match status {
        0 => Ok(()),
        _ => Err(format!(
            "{function} says '{}' ({status})",
            status.to_be_bytes().escape_ascii()
        )),
    }
}

/// What an app gets from Core Audio in a cycle: what was recorded, and room for what to play.
pub struct Cycle<'a> {
    pub input_time: i64,
    pub input: &'a [f32],
    pub output_time: i64,
    pub output: &'a mut [f32],
}

type Work = Box<dyn FnMut(Cycle)>;

/// How long a device may take until it runs. That matters on a virtual machine that is busy.
const PATIENCE: Duration = Duration::from_secs(10);

/// A device that is running for us.
pub struct Io {
    device: AudioObjectID,
    callback: AudioDeviceIOProcID,
}

impl Io {
    /// Starts a device with blocks of `frames`, and waits for the first one. In every cycle, `work`
    /// is called on a thread of Core Audio.
    pub fn start(
        device: AudioObjectID,
        frames: u32,
        mut work: impl FnMut(Cycle) + Send + 'static,
    ) -> Result<Self> {
        // `kAudioDevicePropertyBufferFrameSize`
        if let Err(error) = set(device, code(b"fsiz"), &frames) {
            println!("the device does not take blocks of {frames}: {error}");
        }
        let runs = Arc::new(AtomicBool::new(false));
        let is_called = runs.clone();
        let work = move |cycle: Cycle| {
            work(cycle);
            is_called.store(true, Ordering::Relaxed);
        };
        // Never freed, in case that Core Audio calls once more after the end.
        let work: *mut Work = Box::into_raw(Box::new(Box::new(work)));
        let mut io = Self {
            device,
            callback: None,
        };
        // SAFETY: `callback` may be called with `work` at any time from now on, by one thread.
        let status = unsafe {
            let place = NonNull::from(&mut io.callback);
            AudioDeviceCreateIOProcID(device, Some(callback), work.cast(), place)
        };
        done("AudioDeviceCreateIOProcID", status)?;
        let start = Instant::now();
        // SAFETY: Core Audio has just made the callback for this device.
        done("AudioDeviceStart", unsafe {
            AudioDeviceStart(device, io.callback)
        })?;
        while !runs.load(Ordering::Relaxed) {
            if start.elapsed() > PATIENCE {
                return Err(format!("device {device} has started, but asks for nothing"));
            }
            thread::sleep(Duration::from_millis(1));
        }
        println!("device {device} runs after {:.0?}", start.elapsed());
        Ok(io)
    }
}

impl Drop for Io {
    fn drop(&mut self) {
        // SAFETY: the callback was made for this device, and is destroyed once.
        let statuses = unsafe {
            [
                AudioDeviceStop(self.device, self.callback),
                AudioDeviceDestroyIOProcID(self.device, self.callback),
            ]
        };
        if statuses != [0, 0] {
            println!("stopping the device returned {statuses:?}");
        }
        // For a callback that may still be running.
        thread::sleep(Duration::from_millis(100));
    }
}

unsafe extern "C-unwind" fn callback(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    output_time: NonNull<AudioTimeStamp>,
    work: *mut c_void,
) -> i32 {
    // SAFETY: all pointers are valid during the call, and the output belongs to us.
    unsafe {
        let (input, input_length) = samples(input);
        let (output, output_length) = samples(output);
        (*work.cast::<Work>())(Cycle {
            input_time: input_time.as_ref().mSampleTime as i64,
            input: slice::from_raw_parts(input, input_length),
            output_time: output_time.as_ref().mSampleTime as i64,
            output: slice::from_raw_parts_mut(output, output_length),
        });
    }
    0
}

/// The samples of the only stream, if there is one on this side.
///
/// # Safety
/// The list is a valid one.
unsafe fn samples(list: NonNull<AudioBufferList>) -> (*mut f32, usize) {
    // SAFETY: as the caller promises.
    let list = unsafe { list.as_ref() };
    let buffer = &list.mBuffers[0];
    if list.mNumberBuffers == 0 || buffer.mData.is_null() {
        return (NonNull::dangling().as_ptr(), 0);
    }
    (
        buffer.mData.cast(),
        buffer.mDataByteSize as usize / size_of::<f32>(),
    )
}
