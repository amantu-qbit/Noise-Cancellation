//! What Windows does in its own way.

use super::{mute, odd, told};
use crate::everywhere::Defaults;
use crate::state::{Device, Devices, Kind, Problem};
use ::cpal::traits::{DeviceTrait, HostTrait};
use ::cpal::{DeviceDescription, DeviceType, InterfaceType};
use windows::core::{interface, IUnknown, IUnknown_Vtbl, Result as Answer};
use windows::core::{GUID, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, AudioSessionStateActive, EDataFlow,
    ERole, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

/// What Windows returns if there is no such device, such as a default without any microphone.
const NOT_FOUND: HRESULT = HRESULT(0x8007_0490_u32 as i32);

/// The class behind the sound settings of Windows.
const POLICY: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Microsoft has never described it, but it has been the same since Windows 7, and there is no other
/// way to choose the default device. The functions that stand for a place in the table alone are
/// never called: they take more than is written here.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn get_mix_format(&self) -> HRESULT;
    fn get_device_format(&self) -> HRESULT;
    fn reset_device_format(&self) -> HRESULT;
    fn set_device_format(&self) -> HRESULT;
    fn get_processing_period(&self) -> HRESULT;
    fn set_processing_period(&self) -> HRESULT;
    fn get_share_mode(&self) -> HRESULT;
    fn set_share_mode(&self) -> HRESULT;
    fn get_property_value(&self) -> HRESULT;
    fn set_property_value(&self) -> HRESULT;
    fn set_default_endpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
    fn set_endpoint_visibility(&self) -> HRESULT;
}

pub fn default_inputs() -> Result<Defaults, Problem> {
    defaults(eCapture).map_err(|_| mute())
}

pub fn default_outputs() -> Result<Defaults, Problem> {
    defaults(eRender).map_err(|_| mute())
}

fn defaults(way: EDataFlow) -> Answer<Defaults> {
    // SAFETY: as in `is_recorded`. The text is copied before it is freed, once, as Windows wants it.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let default = |role| match devices.GetDefaultAudioEndpoint(way, role) {
            Ok(device) => {
                let text = device.GetId()?;
                let id = text.to_string();
                CoTaskMemFree(Some(text.as_ptr().cast()));
                Ok(id.ok())
            }
            Err(error) if error.code() == NOT_FOUND => Ok(None),
            Err(error) => Err(error),
        };
        Ok(Defaults {
            general: default(eConsole)?,
            calls: default(eCommunications)?,
        })
    }
}

pub fn set_defaults(defaults: &Defaults) -> Result<(), Problem> {
    // The settings always choose the first two together.
    let roles = [
        (eConsole, &defaults.general),
        (eMultimedia, &defaults.general),
        (eCommunications, &defaults.calls),
    ];
    let set = || -> Answer<()> {
        // SAFETY: as in `is_recorded`. The table of the interface is as above.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let policy: IPolicyConfig = CoCreateInstance(&POLICY, None, CLSCTX_ALL)?;
            for (role, id) in roles {
                if let Some(id) = id {
                    let id = HSTRING::from(id);
                    policy
                        .set_default_endpoint(PCWSTR(id.as_ptr()), role)
                        .ok()?;
                }
            }
            Ok(())
        }
    };
    set().map_err(|_| odd())
}

pub fn scan() -> Result<Devices, Problem> {
    let host = ::cpal::default_host();
    let defaults = [host.default_input_device(), host.default_output_device()];
    let defaults = defaults.map(|device| device.and_then(|device| device.id().ok()));
    let mut devices = Devices::default();
    for device in host.devices().map_err(told)? {
        // One that disappears at this moment.
        let (Ok(id), Ok(description)) = (device.id(), device.description()) else {
            continue;
        };
        let list = match device.supports_input() {
            true => &mut devices.inputs,
            false => &mut devices.outputs,
        };
        list.push(Device {
            default: defaults.iter().flatten().any(|default| *default == id),
            id: id.id().into(),
            name: description.name().into(),
            kind: kind(&description),
        });
    }
    Ok(devices)
}

fn kind(description: &DeviceDescription) -> Kind {
    let name = description.name();
    match (description.interface_type(), description.device_type()) {
        _ if name.contains("Virtual") || name.contains("VB-Audio") => Kind::Virtual,
        (InterfaceType::Virtual, _) | (_, DeviceType::Virtual) => Kind::Virtual,
        (InterfaceType::Bluetooth, _) => Kind::Bluetooth,
        (_, DeviceType::Headset | DeviceType::Headphones) => Kind::Headset,
        (InterfaceType::Usb, _) => Kind::Usb,
        (InterfaceType::BuiltIn, _) => Kind::Builtin,
        _ => Kind::Other,
    }
}

/// Whether an app records from the device with this id right now: one of the sessions that it has
/// with other programs is active then.
pub fn is_recorded(id: &str) -> Answer<bool> {
    // SAFETY: the id outlives the call that reads it, and only sessions that are there are asked
    // for. A thread that has been set up in the other mode refuses the first call, and everything
    // works there all the same.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDevice(&HSTRING::from(id))?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let sessions = manager.GetSessionEnumerator()?;
        for place in 0..sessions.GetCount()? {
            if sessions.GetSession(place)?.GetState()? == AudioSessionStateActive {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Windows does not ask. If the person has switched microphones off, opening one fails.
pub fn ask_for_microphone() -> Result<(), Problem> {
    Ok(())
}

pub fn outputs_can_be_recorded() -> bool {
    true
}
