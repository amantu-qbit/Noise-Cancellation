//! The objects that Core Audio sees, and what they answer when it asks for their properties.

use crate::abi::{
    class, device, element, error, object, operation, plug_in, scope, stream, value, Address,
    Channel, Format, Layout, ObjectId, Range, RangedFormat, Status,
};
use crate::clock::PERIOD;
use crate::{system, DELAY, FEED_MODEL, FEED_UID, MICROPHONE_NAME, MICROPHONE_UID, SAMPLE_RATE};
use std::mem::size_of;
use std::slice;

/// A device and its only stream, of one channel.
///
/// One channel is what the microphones of Macs, headsets and earphones have, so every call app is
/// at home with it. With two, an app that takes the left one only, or the sum of both, would have
/// to be thought of.
#[derive(Debug)]
pub struct Device {
    pub id: ObjectId,
    pub stream: ObjectId,
    pub uid: &'static str,
    pub model: &'static str,
    pub name: &'static str,
    /// Whether apps record from it or play into it: the input or the output scope.
    pub direction: u32,
    /// What the driver does for it in an I/O cycle.
    pub operation: u32,
    pub terminal: u32,
    pub latency: u32,
    pub is_hidden: bool,
}

/// The microphone comes first: Core Audio numbers devices in this order, and some apps expect a
/// device's streams to have the numbers right after its own.
pub static DEVICES: [Device; 2] = [
    Device {
        id: 2,
        stream: 3,
        uid: MICROPHONE_UID,
        // The same in all versions: apps may remember what they know about a model.
        model: MICROPHONE_UID,
        name: MICROPHONE_NAME,
        direction: scope::INPUT,
        operation: operation::READ_INPUT,
        terminal: value::TERMINAL_MICROPHONE,
        latency: DELAY,
        is_hidden: false,
    },
    Device {
        id: 4,
        stream: 5,
        uid: FEED_UID,
        model: FEED_MODEL,
        name: "Quell Microphone Feed",
        direction: scope::OUTPUT,
        operation: operation::WRITE_MIX,
        terminal: value::TERMINAL_LINE,
        latency: 0,
        is_hidden: true,
    },
];

static DEVICE_IDS: [ObjectId; 2] = [DEVICES[0].id, DEVICES[1].id];

const SAMPLE_RATES: Range = Range {
    minimum: SAMPLE_RATE as f64,
    maximum: SAMPLE_RATE as f64,
};

const FORMAT: Format = Format {
    sample_rate: SAMPLE_RATE as f64,
    format: value::FORMAT_LINEAR_PCM,
    flags: value::FORMAT_IS_FLOAT | value::FORMAT_IS_PACKED,
    bytes_per_packet: size_of::<f32>() as u32,
    frames_per_packet: 1,
    bytes_per_frame: size_of::<f32>() as u32,
    channels: 1,
    bits_per_channel: 8 * size_of::<f32>() as u32,
    reserved: 0,
};

const LAYOUT: Layout = Layout {
    tag: value::LAYOUT_BY_DESCRIPTIONS,
    bitmap: 0,
    count: 1,
    channels: [Channel {
        label: value::LABEL_MONO,
        flags: 0,
        coordinates: [0.0; 3],
    }],
};

/// What an object answers when asked for a property.
#[derive(Clone, Copy, Debug)]
pub enum Answer {
    Data(Data),
    /// A CFString with this text.
    Text(&'static str),
    /// The CFURL of the microphone's picture.
    Icon,
    /// Those of the objects whose class the qualifier asks for. All of them are of this class.
    Owned(u32, &'static [ObjectId]),
    /// The device whose UID the qualifier is.
    DeviceWithUid,
}

/// Numbers as the bytes that Core Audio gets.
#[derive(Clone, Copy, Debug)]
pub struct Data {
    bytes: [u8; size_of::<RangedFormat>()],
    size: usize,
    /// For a list, the size of an item: who has room for a few items only gets those.
    item: Option<usize>,
}

/// Types that Core Audio may get byte by byte.
///
/// # Safety
/// The type consists of numbers, without gaps between them.
pub unsafe trait Numbers: Copy {}

// SAFETY: a number.
unsafe impl Numbers for u32 {}
// SAFETY: a number.
unsafe impl Numbers for f64 {}
// SAFETY: two numbers of the same type.
unsafe impl Numbers for [u32; 2] {}
// SAFETY: two numbers of the same type.
unsafe impl Numbers for Range {}
// SAFETY: a number of 8 bytes and eight of 4, in this order.
unsafe impl Numbers for Format {}
// SAFETY: two of the types above, both of which take up multiples of 8 bytes.
unsafe impl Numbers for RangedFormat {}
// SAFETY: eight numbers of 4 bytes.
unsafe impl Numbers for Layout {}

impl Data {
    pub fn one(value: impl Numbers) -> Self {
        Self {
            item: None,
            ..Self::list(&[value])
        }
    }

    pub fn list<T: Numbers>(items: &[T]) -> Self {
        // SAFETY: the slice is valid, and `Numbers` have no bytes that are not set.
        let source = unsafe { slice::from_raw_parts(items.as_ptr().cast(), size_of_val(items)) };
        let mut bytes = [0; size_of::<RangedFormat>()];
        bytes[..source.len()].copy_from_slice(source);
        Self {
            bytes,
            size: source.len(),
            item: Some(size_of::<T>()),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.size]
    }

    /// What somebody with room for so many bytes gets: all of it, or of a list whole items.
    pub fn that_fits(&self, room: usize) -> Result<&[u8], Status> {
        match self.item {
            _ if room >= self.size => Ok(self.bytes()),
            Some(item) => Ok(&self.bytes[..room / item * item]),
            None => Err(error::BAD_PROPERTY_SIZE),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Object {
    PlugIn,
    Device(&'static Device),
    Stream(&'static Device),
}

impl Object {
    pub fn with_id(id: ObjectId) -> Result<Self, Status> {
        if id == value::PLUG_IN_OBJECT {
            return Ok(Self::PlugIn);
        }
        let device = DEVICES
            .iter()
            .find(|device| [device.id, device.stream].contains(&id));
        match device {
            Some(device) if device.id == id => Ok(Self::Device(device)),
            Some(device) => Ok(Self::Stream(device)),
            None => Err(error::BAD_OBJECT),
        }
    }

    /// The answer to the question for the property at `address`, or an error if the object has no
    /// such property. `is_running` tells whether somebody uses the device.
    pub fn property(self, address: &Address, is_running: bool) -> Result<Answer, Status> {
        // Device-wide properties are asked for on the side that an app uses, too. Firefox does it.
        let has_scope = match self {
            Self::PlugIn => address.scope == scope::GLOBAL,
            _ => [scope::GLOBAL, scope::INPUT, scope::OUTPUT].contains(&address.scope),
        };
        if !has_scope || address.element != element::MAIN {
            return Err(error::UNKNOWN_PROPERTY);
        }
        let answer = match self {
            Self::PlugIn => plug_in_property(address.selector),
            Self::Device(device) => device_property(device, address, is_running),
            Self::Stream(device) => stream_property(device, address.selector),
        };
        answer.ok_or(error::UNKNOWN_PROPERTY)
    }

    /// Whether apps may set the property. They cannot change any, but some set the rate and the
    /// format without looking whether that is needed.
    pub fn is_settable(self, selector: u32) -> bool {
        match self {
            Self::PlugIn => false,
            Self::Device(_) => selector == device::SAMPLE_RATE,
            Self::Stream(_) => {
                [stream::VIRTUAL_FORMAT, stream::PHYSICAL_FORMAT].contains(&selector)
            }
        }
    }
}

fn plug_in_property(selector: u32) -> Option<Answer> {
    Some(match selector {
        object::BASE_CLASS => number(class::OBJECT),
        object::CLASS => number(class::PLUG_IN),
        object::OWNER => number(value::NO_OBJECT),
        object::OWNED_OBJECTS => Answer::Owned(class::DEVICE, &DEVICE_IDS),
        object::MANUFACTURER => Answer::Text("Quell"),
        plug_in::DEVICES => list(&DEVICE_IDS),
        plug_in::DEVICE_WITH_UID => Answer::DeviceWithUid,
        // Relative to the bundle of the driver: it is the bundle itself.
        plug_in::RESOURCE_BUNDLE => Answer::Text(""),
        _ => return None,
    })
}

fn device_property(device: &'static Device, address: &Address, is_running: bool) -> Option<Answer> {
    let is_own_side = address.scope == device.direction;
    let has_side = address.scope != scope::GLOBAL;
    let streams = match address.scope {
        scope if scope == scope::GLOBAL || is_own_side => slice::from_ref(&device.stream),
        _ => &[],
    };
    Some(match address.selector {
        object::BASE_CLASS => number(class::OBJECT),
        object::CLASS => number(class::DEVICE),
        object::OWNER => number(value::PLUG_IN_OBJECT),
        object::OWNED_OBJECTS => Answer::Owned(class::STREAM, streams),
        object::NAME => Answer::Text(device.name),
        object::MANUFACTURER => Answer::Text("Quell"),
        object::FIRMWARE_VERSION => Answer::Text(env!("CARGO_PKG_VERSION")),
        device::UID => Answer::Text(device.uid),
        device::MODEL_UID => Answer::Text(device.model),
        device::TRANSPORT => number(value::TRANSPORT_VIRTUAL),
        // A device is related to itself. That it has something to do with the other one is nobody
        // else's business: the feed is hidden for a reason.
        device::RELATED_DEVICES => list(slice::from_ref(&device.id)),
        device::CLOCK_DOMAIN => number(0),
        device::IS_ALIVE => number(1),
        device::IS_RUNNING => number(is_running.into()),
        // People can make the microphone the default in the system's settings, and many apps show
        // no others. Nothing can be the default for playing or for the system's own sounds.
        device::CAN_BE_DEFAULT if has_side => number((is_own_side && !device.is_hidden).into()),
        device::CAN_BE_SYSTEM_DEFAULT if has_side => number(0),
        device::LATENCY if has_side => number(if is_own_side { device.latency } else { 0 }),
        device::SAFETY_OFFSET if has_side => number(0),
        device::STREAMS => list(streams),
        // None: a call app that turns microphones up and down by itself leaves this one alone.
        device::CONTROLS => list::<u32>(&[]),
        device::SAMPLE_RATE => Answer::Data(Data::one(SAMPLE_RATES.minimum)),
        device::SAMPLE_RATES => list(&[SAMPLE_RATES]),
        device::ICON if !device.is_hidden && system::Object::icon().is_some() => Answer::Icon,
        device::IS_HIDDEN => number(device.is_hidden.into()),
        device::STEREO_CHANNELS if is_own_side => Answer::Data(Data::one([1_u32, 1])),
        device::CHANNEL_LAYOUT if is_own_side => Answer::Data(Data::one(LAYOUT)),
        device::ZERO_TIME_STAMP_PERIOD => number(PERIOD),
        // The time stamps are exact. There is nothing to smooth.
        device::CLOCK_ALGORITHM => number(value::CLOCK_RAW),
        device::CLOCK_IS_STABLE => number(1),
        _ => return None,
    })
}

fn stream_property(device: &'static Device, selector: u32) -> Option<Answer> {
    Some(match selector {
        object::BASE_CLASS => number(class::OBJECT),
        object::CLASS => number(class::STREAM),
        object::OWNER => number(device.id),
        object::OWNED_OBJECTS => list::<u32>(&[]),
        stream::IS_ACTIVE => number(1),
        stream::DIRECTION => number((device.direction == scope::INPUT).into()),
        stream::TERMINAL => number(device.terminal),
        stream::STARTING_CHANNEL => number(1),
        // The device has already said how late the sound is. The two are added up.
        stream::LATENCY => number(0),
        stream::VIRTUAL_FORMAT | stream::PHYSICAL_FORMAT => Answer::Data(Data::one(FORMAT)),
        stream::VIRTUAL_FORMATS | stream::PHYSICAL_FORMATS => list(&[RangedFormat {
            format: FORMAT,
            sample_rates: SAMPLE_RATES,
        }]),
        _ => return None,
    })
}

fn number(value: u32) -> Answer {
    Answer::Data(Data::one(value))
}

fn list<T: Numbers>(items: &[T]) -> Answer {
    Answer::Data(Data::list(items))
}
