//! What Windows does in its own way.

use super::told;
use crate::state::{Device, Devices, Kind, Problem};
use ::cpal::traits::{DeviceTrait, HostTrait};
use ::cpal::{DeviceDescription, DeviceType, InterfaceType};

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

/// Windows does not ask. If the person has switched microphones off, opening one fails.
pub fn ask_for_microphone() -> Result<(), Problem> {
    Ok(())
}

pub fn outputs_can_be_recorded() -> bool {
    true
}
