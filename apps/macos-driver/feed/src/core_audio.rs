//! The functions of Core Audio that apps call, as far as the feed needs them.

use crate::player::Player;
use crate::Error;
use objc2_core_audio::{
    kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyDeviceIsRunningSomewhere,
    kAudioDevicePropertyDeviceUID, kAudioDevicePropertyModelUID,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioObjectUnknown,
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectSetPropertyData,
};
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::{CFRetained, CFString};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::slice;

const SYSTEM: AudioObjectID = kAudioObjectSystemObject as AudioObjectID;

fn address(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// The value of a property, `None` if the object does not have it. A text, if there is one, is
/// what the question is about.
///
/// # Safety
/// The property is a `T`.
unsafe fn get<T>(object: AudioObjectID, selector: u32, about: Option<&CFString>) -> Option<T> {
    let address = address(selector);
    let text: *const CFString = about.map_or(ptr::null(), ptr::from_ref);
    let text_size = if text.is_null() {
        0
    } else {
        size_of_val(&text) as u32
    };
    let (mut value, mut size) = (MaybeUninit::<T>::uninit(), size_of::<T>() as u32);
    // SAFETY: all pointers are valid, and the last one for as many bytes as stated.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            text_size,
            (&raw const text).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    // SAFETY: Core Audio has filled the value, which is a `T` by the caller's promise.
    (status == 0 && size as usize == size_of::<T>()).then(|| unsafe { value.assume_init() })
}

/// Sets a property, if the object lets us.
///
/// # Safety
/// The property is a `T`.
unsafe fn set<T>(object: AudioObjectID, selector: u32, value: T) {
    let (address, size) = (address(selector), size_of::<T>() as u32);
    // SAFETY: all pointers are valid, and the last one for as many bytes as stated.
    unsafe {
        AudioObjectSetPropertyData(
            object,
            NonNull::from(&address),
            0,
            ptr::null(),
            size,
            NonNull::from(&value).cast(),
        )
    };
}

/// A device that Core Audio knows. After its server was started again, it has another number.
#[derive(Clone, Copy, Debug)]
pub struct Device(AudioObjectID);

impl Device {
    /// Finds hidden devices, too, which are in no list.
    pub fn with_uid(uid: &str) -> Option<Self> {
        let (selector, uid) = (
            kAudioHardwarePropertyTranslateUIDToDevice,
            CFString::from_str(uid),
        );
        // SAFETY: the property is the number of a device.
        unsafe { get(SYSTEM, selector, Some(&uid)) }
            .filter(|&device| device != kAudioObjectUnknown)
            .map(Self)
    }

    /// The microphone that apps get if they do not ask for a certain one.
    pub fn default_input() -> Option<Self> {
        Self::default(kAudioHardwarePropertyDefaultInputDevice)
    }

    /// The same for loudspeakers.
    pub fn default_output() -> Option<Self> {
        Self::default(kAudioHardwarePropertyDefaultOutputDevice)
    }

    fn default(selector: u32) -> Option<Self> {
        // SAFETY: the callers ask for properties that are the number of a device.
        unsafe { get(SYSTEM, selector, None) }
            .filter(|&device| device != kAudioObjectUnknown)
            .map(Self)
    }

    pub fn make_default_input(self) {
        // SAFETY: the property is the number of a device.
        unsafe { set(SYSTEM, kAudioHardwarePropertyDefaultInputDevice, self.0) };
    }

    pub fn uid(self) -> Option<String> {
        self.text(kAudioDevicePropertyDeviceUID)
    }

    /// What kind of device it is. Ours tells its version by it.
    pub fn model(self) -> Option<String> {
        self.text(kAudioDevicePropertyModelUID)
    }

    /// Whether any app records from it or plays into it.
    pub fn is_running_somewhere(self) -> bool {
        // SAFETY: the property is a number of 32 bits.
        let answer =
            unsafe { get::<u32>(self.0, kAudioDevicePropertyDeviceIsRunningSomewhere, None) };
        answer == Some(1)
    }

    fn text(self, selector: u32) -> Option<String> {
        // SAFETY: the callers ask for properties that are CFStrings.
        let text = unsafe { get::<*mut CFString>(self.0, selector, None) }?;
        // SAFETY: the string is ours to release.
        NonNull::new(text).map(|text| unsafe { CFRetained::from_raw(text) }.to_string())
    }

    /// Plays into the only stream of the device, which has one channel of floats, in blocks of
    /// `frames` if the device allows it.
    pub fn play(self, player: Player, frames: u32) -> Result<Stream, Error> {
        // SAFETY: the property is a number of 32 bits.
        unsafe { set(self.0, kAudioDevicePropertyBufferFrameSize, frames) };
        // Never freed, for the reason that is given there.
        let player: &'static Player = Box::leak(Box::new(player));
        let mut stream = Stream {
            device: self.0,
            callback: None,
            player,
        };
        let client = ptr::from_ref(player).cast_mut().cast();
        // SAFETY: `callback` may be called with the player at any time from now on.
        let status = unsafe {
            let place = NonNull::from(&mut stream.callback);
            AudioDeviceCreateIOProcID(self.0, Some(callback), client, place)
        };
        check("AudioDeviceCreateIOProcID", status)?;
        // SAFETY: Core Audio has just made the callback for this device.
        check("AudioDeviceStart", unsafe {
            AudioDeviceStart(self.0, stream.callback)
        })?;
        Ok(stream)
    }
}

fn check(function: &'static str, status: i32) -> Result<(), Error> {
    match status {
        0 => Ok(()),
        status => Err(Error::CoreAudio { function, status }),
    }
}

/// Sound that is being played.
#[derive(Debug)]
pub struct Stream {
    device: AudioObjectID,
    callback: AudioDeviceIOProcID,
    player: &'static Player,
}

impl Stream {
    pub fn is_running(&self) -> bool {
        self.player.is_running()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if self.callback.is_some() {
            // Should the device have gone in the meantime, there is nothing to stop any more.
            // SAFETY: the callback was made for this device, and is destroyed once.
            unsafe {
                AudioDeviceStop(self.device, self.callback);
                AudioDeviceDestroyIOProcID(self.device, self.callback);
            }
        }
        self.player.close();
    }
}

unsafe extern "C-unwind" fn callback(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    _input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    player: *mut c_void,
) -> i32 {
    // SAFETY: Core Audio passes on the player that it was given, which is never freed.
    let player = unsafe { &*player.cast::<Player>() };
    // SAFETY: the list is valid during the call.
    let output = unsafe { output.as_ref() };
    let buffer = &output.mBuffers[0];
    if output.mNumberBuffers > 0 && !buffer.mData.is_null() {
        let length = buffer.mDataByteSize as usize / size_of::<f32>();
        // SAFETY: the buffer belongs to us during the call, and has as many bytes as it says.
        player.play(unsafe { slice::from_raw_parts_mut(buffer.mData.cast(), length) });
    }
    0
}
