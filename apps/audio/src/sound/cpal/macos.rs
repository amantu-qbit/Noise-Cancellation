//! What macOS does in its own way.

use crate::everywhere::Defaults;
use crate::sound::{denied, odd};
use crate::state::{Code, Device, Devices, Kind, Problem};
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_audio::{
    kAudioDevicePropertyDeviceUID, kAudioDevicePropertyIsHidden, kAudioDevicePropertyStreams,
    kAudioDevicePropertyTransportType, kAudioDeviceTransportTypeAggregate,
    kAudioDeviceTransportTypeAutoAggregate, kAudioDeviceTransportTypeBluetooth,
    kAudioDeviceTransportTypeBluetoothLE, kAudioDeviceTransportTypeBuiltIn,
    kAudioDeviceTransportTypeUSB, kAudioDeviceTransportTypeVirtual,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyDevices, kAudioObjectPropertyElementMain, kAudioObjectPropertyName,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, AudioObjectGetPropertyData,
    AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    AudioObjectSetPropertyData,
};
use objc2_core_foundation::{CFRetained, CFString};
use objc2_foundation::NSProcessInfo;
use std::ptr::{null, null_mut, NonNull};
use std::sync::Once;

/// Beginning of the id of a device that cpal makes to record what an output plays. It is private,
/// but not to ourselves.
const HELPER: &str = "com.cpal.";

/// cpal does not say how a device is connected, and which ones do not want to be seen.
pub fn scan() -> Result<Devices, Problem> {
    let default_input = SYSTEM.number(kAudioHardwarePropertyDefaultInputDevice);
    let default_output = SYSTEM.number(kAudioHardwarePropertyDefaultOutputDevice);
    let mut devices = Devices::default();
    for id in SYSTEM.numbers(
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    ) {
        let object = Object(id);
        let Some(uid) = object.text(kAudioDevicePropertyDeviceUID) else {
            continue;
        };
        if uid.starts_with(HELPER) || object.number(kAudioDevicePropertyIsHidden) == Some(1) {
            continue;
        }
        let device = Device {
            name: object
                .text(kAudioObjectPropertyName)
                .unwrap_or_else(|| uid.clone()),
            id: uid,
            default: false,
            kind: kind(
                object
                    .number(kAudioDevicePropertyTransportType)
                    .unwrap_or_default(),
            ),
        };
        let has = |scope| {
            !object
                .numbers(kAudioDevicePropertyStreams, scope)
                .is_empty()
        };
        if has(kAudioObjectPropertyScopeInput) {
            devices.inputs.push(Device {
                default: default_input == Some(id),
                ..device.clone()
            });
        }
        if has(kAudioObjectPropertyScopeOutput) {
            devices.outputs.push(Device {
                default: default_output == Some(id),
                ..device
            });
        }
    }
    Ok(devices)
}

const SYSTEM: Object = Object(kAudioObjectSystemObject as AudioObjectID);

/// A Mac has one microphone for everything.
pub fn default_inputs() -> Result<Defaults, Problem> {
    let input = SYSTEM.number(kAudioHardwarePropertyDefaultInputDevice);
    let id = input.and_then(|input| Object(input).text(kAudioDevicePropertyDeviceUID));
    Ok(Defaults {
        general: id.clone(),
        calls: id,
    })
}

pub fn set_defaults(defaults: &Defaults) -> Result<(), Problem> {
    let Some(id) = &defaults.general else {
        return Ok(());
    };
    let devices = SYSTEM.numbers(
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
    );
    let is_it =
        |device: &u32| Object(*device).text(kAudioDevicePropertyDeviceUID).as_ref() == Some(id);
    let device = devices.into_iter().find(is_it).ok_or_else(odd)?;
    let address = address(
        kAudioHardwarePropertyDefaultInputDevice,
        kAudioObjectPropertyScopeGlobal,
    );
    // SAFETY: all pointers are valid for the call, and the property is the number of a device.
    let status = unsafe {
        let (address, data) = (NonNull::from(&address), NonNull::from(&device));
        let size = size_of_val(&device) as u32;
        AudioObjectSetPropertyData(SYSTEM.0, address, 0, null(), size, data.cast())
    };
    match status {
        0 => Ok(()),
        _ => Err(odd()),
    }
}

#[allow(non_upper_case_globals)] // Names of Core Audio.
fn kind(transport: u32) -> Kind {
    match transport {
        kAudioDeviceTransportTypeBuiltIn => Kind::Builtin,
        kAudioDeviceTransportTypeUSB => Kind::Usb,
        kAudioDeviceTransportTypeBluetooth | kAudioDeviceTransportTypeBluetoothLE => {
            Kind::Bluetooth
        }
        kAudioDeviceTransportTypeVirtual
        | kAudioDeviceTransportTypeAggregate
        | kAudioDeviceTransportTypeAutoAggregate => Kind::Virtual,
        _ => Kind::Other,
    }
}

/// Something that Core Audio knows: a device, or the system itself.
#[derive(Clone, Copy)]
struct Object(AudioObjectID);

impl Object {
    fn number(self, property: u32) -> Option<u32> {
        self.numbers(property, kAudioObjectPropertyScopeGlobal)
            .first()
            .copied()
    }

    /// The numbers that `property` consists of, none if the object does not have it.
    fn numbers(self, property: u32, scope: u32) -> Vec<u32> {
        let address = address(property, scope);
        let mut size = 0;
        // SAFETY: all pointers are valid for the call.
        let status = unsafe {
            let size = NonNull::from(&mut size);
            AudioObjectGetPropertyDataSize(self.0, NonNull::from(&address), 0, null(), size)
        };
        let mut numbers = vec![0u32; if status == 0 { size as usize / 4 } else { 0 }];
        size = 4 * numbers.len() as u32;
        // SAFETY: there is room for `size` bytes, and whatever they are, they make numbers.
        let status = unsafe {
            let (size, data) = (NonNull::from(&mut size), NonNull::from(&mut numbers[..]));
            let address = NonNull::from(&address);
            AudioObjectGetPropertyData(self.0, address, 0, null(), size, data.cast())
        };
        numbers.truncate(if status == 0 { size as usize / 4 } else { 0 });
        numbers
    }

    /// The text of `property`, which has to be one that is a text.
    fn text(self, property: u32) -> Option<String> {
        let address = address(property, kAudioObjectPropertyScopeGlobal);
        let mut text: *mut CFString = null_mut();
        let mut size = size_of_val(&text) as u32;
        // SAFETY: there is room for a pointer, which is what properties that are a text consist of.
        unsafe {
            let (size, data) = (NonNull::from(&mut size), NonNull::from(&mut text));
            let address = NonNull::from(&address);
            AudioObjectGetPropertyData(self.0, address, 0, null(), size, data.cast());
        }
        // SAFETY: the pointer is still null if the call has failed. Otherwise the text is ours.
        let text = unsafe { CFRetained::from_raw(NonNull::new(text)?) };
        Some(text.to_string())
    }
}

fn address(property: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: property,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Without permission a Mac lets an app record, but nothing except silence.
pub fn ask_for_microphone() -> Result<(), Problem> {
    static ASKED: Once = Once::new();
    // SAFETY: a constant of the system, which is there as soon as the app runs.
    let Some(sound) = (unsafe { AVMediaTypeAudio }) else {
        return Ok(());
    };
    // SAFETY: has no preconditions but a media type that exists.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(sound) };
    match status {
        AVAuthorizationStatus::Authorized => Ok(()),
        AVAuthorizationStatus::NotDetermined => {
            ASKED.call_once(|| {
                // The answer is seen at the next attempt.
                let answered = RcBlock::new(|_: Bool| {});
                // SAFETY: as above. The block may be called from any thread.
                unsafe {
                    AVCaptureDevice::requestAccessForMediaType_completionHandler(sound, &answered);
                }
            });
            let message = "macOS is asking whether Quell may use the microphone.";
            Err(Problem::new(Code::Asking, message))
        }
        _ => Err(denied()),
    }
}

/// The way in which cpal does it works from macOS 14.6 on.
pub fn outputs_can_be_recorded() -> bool {
    let version = NSProcessInfo::processInfo().operatingSystemVersion();
    (version.majorVersion, version.minorVersion) >= (14, 6)
}
