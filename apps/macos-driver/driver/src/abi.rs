//! What Apple's headers define for a driver: constants, structures, and the table of functions
//! through which Core Audio calls it.
//!
//! All of it is written by hand, because the generated bindings leave out the table of functions.
//! `tests/headers.rs` has a compiler for C compare it with Apple's headers.

use std::ffi::c_void;

/// An `OSStatus`: 0 if all went well, otherwise one of [`error`].
pub type Status = i32;

/// An `AudioObjectID`: the number of the plug-in, a device or a stream.
pub type ObjectId = u32;

/// The number that a four-letter code of Core Audio stands for.
pub const fn code(letters: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*letters)
}

/// Declares constants under short names. Apple's names stay with them, in the documentation and in
/// `ALL`, for the comparison with the headers and for messages.
macro_rules! constants {
    ($(#[$text:meta])* $module:ident: $kind:ty; $($name:ident = $apple:ident: $value:expr;)*) => {
        $(#[$text])*
        pub mod $module {
            #[allow(unused_imports)]
            use super::code;

            $(#[doc = concat!("`", stringify!($apple), "`")]
            pub const $name: $kind = $value;)*

            /// Every constant of this module under Apple's name.
            pub const ALL: &[(&str, $kind)] = &[$((stringify!($apple), $name)),*];
        }
    };
}

constants! {
    /// What functions return if something is wrong.
    error: i32;
    NONE = kAudioHardwareNoError: 0;
    BAD_OBJECT = kAudioHardwareBadObjectError: code(b"!obj") as i32;
    BAD_DEVICE = kAudioHardwareBadDeviceError: code(b"!dev") as i32;
    BAD_STREAM = kAudioHardwareBadStreamError: code(b"!str") as i32;
    BAD_PROPERTY_SIZE = kAudioHardwareBadPropertySizeError: code(b"!siz") as i32;
    UNKNOWN_PROPERTY = kAudioHardwareUnknownPropertyError: code(b"who?") as i32;
    ILLEGAL_OPERATION = kAudioHardwareIllegalOperationError: code(b"nope") as i32;
    UNSUPPORTED_OPERATION = kAudioHardwareUnsupportedOperationError: code(b"unop") as i32;
    UNSUPPORTED_FORMAT = kAudioDeviceUnsupportedFormatError: code(b"!dat") as i32;
    NO_INTERFACE = E_NOINTERFACE: 0x8000_0004_u32 as i32;
    NO_POINTER = E_POINTER: 0x8000_0005_u32 as i32;
}

constants! {
    /// Classes of objects.
    class: u32;
    OBJECT = kAudioObjectClassID: code(b"aobj");
    PLUG_IN = kAudioPlugInClassID: code(b"aplg");
    DEVICE = kAudioDeviceClassID: code(b"adev");
    STREAM = kAudioStreamClassID: code(b"astr");
}

constants! {
    /// The side of an object that a property belongs to.
    scope: u32;
    GLOBAL = kAudioObjectPropertyScopeGlobal: code(b"glob");
    INPUT = kAudioObjectPropertyScopeInput: code(b"inpt");
    OUTPUT = kAudioObjectPropertyScopeOutput: code(b"outp");
    PLAY_THROUGH = kAudioObjectPropertyScopePlayThrough: code(b"ptru");
    ANY = kAudioObjectPropertyScopeWildcard: code(b"****");
}

constants! {
    /// The channel that a property belongs to, or the object as a whole.
    element: u32;
    // The SDKs before macOS 12 know it by another name only.
    MAIN = kAudioObjectPropertyElementMaster: 0;
    ANY = kAudioObjectPropertyElementWildcard: 0xFFFF_FFFF;
}

constants! {
    /// Properties of objects of every class.
    object: u32;
    BASE_CLASS = kAudioObjectPropertyBaseClass: code(b"bcls");
    CLASS = kAudioObjectPropertyClass: code(b"clas");
    OWNER = kAudioObjectPropertyOwner: code(b"stdv");
    OWNED_OBJECTS = kAudioObjectPropertyOwnedObjects: code(b"ownd");
    NAME = kAudioObjectPropertyName: code(b"lnam");
    MODEL_NAME = kAudioObjectPropertyModelName: code(b"lmod");
    MANUFACTURER = kAudioObjectPropertyManufacturer: code(b"lmak");
    ELEMENT_NAME = kAudioObjectPropertyElementName: code(b"lchn");
    ELEMENT_CATEGORY_NAME = kAudioObjectPropertyElementCategoryName: code(b"lccn");
    ELEMENT_NUMBER_NAME = kAudioObjectPropertyElementNumberName: code(b"lcnn");
    IDENTIFY = kAudioObjectPropertyIdentify: code(b"iden");
    SERIAL_NUMBER = kAudioObjectPropertySerialNumber: code(b"snum");
    FIRMWARE_VERSION = kAudioObjectPropertyFirmwareVersion: code(b"fwvn");
    CUSTOM_PROPERTIES = kAudioObjectPropertyCustomPropertyInfoList: code(b"cust");
}

constants! {
    /// Properties of the plug-in.
    plug_in: u32;
    BUNDLE_ID = kAudioPlugInPropertyBundleID: code(b"piid");
    DEVICES = kAudioPlugInPropertyDeviceList: code(b"dev#");
    DEVICE_WITH_UID = kAudioPlugInPropertyTranslateUIDToDevice: code(b"uidd");
    BOXES = kAudioPlugInPropertyBoxList: code(b"box#");
    BOX_WITH_UID = kAudioPlugInPropertyTranslateUIDToBox: code(b"uidb");
    CLOCKS = kAudioPlugInPropertyClockDeviceList: code(b"clk#");
    CLOCK_WITH_UID = kAudioPlugInPropertyTranslateUIDToClockDevice: code(b"uidc");
    RESOURCE_BUNDLE = kAudioPlugInPropertyResourceBundle: code(b"rsrc");
}

constants! {
    /// Properties of devices.
    device: u32;
    CONFIGURATION_APPLICATION = kAudioDevicePropertyConfigurationApplication: code(b"capp");
    UID = kAudioDevicePropertyDeviceUID: code(b"uid ");
    MODEL_UID = kAudioDevicePropertyModelUID: code(b"muid");
    TRANSPORT = kAudioDevicePropertyTransportType: code(b"tran");
    RELATED_DEVICES = kAudioDevicePropertyRelatedDevices: code(b"akin");
    CLOCK_DOMAIN = kAudioDevicePropertyClockDomain: code(b"clkd");
    IS_ALIVE = kAudioDevicePropertyDeviceIsAlive: code(b"livn");
    IS_RUNNING = kAudioDevicePropertyDeviceIsRunning: code(b"goin");
    CAN_BE_DEFAULT = kAudioDevicePropertyDeviceCanBeDefaultDevice: code(b"dflt");
    CAN_BE_SYSTEM_DEFAULT = kAudioDevicePropertyDeviceCanBeDefaultSystemDevice: code(b"sflt");
    LATENCY = kAudioDevicePropertyLatency: code(b"ltnc");
    STREAMS = kAudioDevicePropertyStreams: code(b"stm#");
    CONTROLS = kAudioObjectPropertyControlList: code(b"ctrl");
    SAFETY_OFFSET = kAudioDevicePropertySafetyOffset: code(b"saft");
    SAMPLE_RATE = kAudioDevicePropertyNominalSampleRate: code(b"nsrt");
    SAMPLE_RATES = kAudioDevicePropertyAvailableNominalSampleRates: code(b"nsr#");
    ICON = kAudioDevicePropertyIcon: code(b"icon");
    IS_HIDDEN = kAudioDevicePropertyIsHidden: code(b"hidn");
    STEREO_CHANNELS = kAudioDevicePropertyPreferredChannelsForStereo: code(b"dch2");
    CHANNEL_LAYOUT = kAudioDevicePropertyPreferredChannelLayout: code(b"srnd");
    ZERO_TIME_STAMP_PERIOD = kAudioDevicePropertyZeroTimeStampPeriod: code(b"ring");
    CLOCK_ALGORITHM = kAudioDevicePropertyClockAlgorithm: code(b"clok");
    CLOCK_IS_STABLE = kAudioDevicePropertyClockIsStable: code(b"cstb");
}

constants! {
    /// Properties of streams.
    stream: u32;
    IS_ACTIVE = kAudioStreamPropertyIsActive: code(b"sact");
    DIRECTION = kAudioStreamPropertyDirection: code(b"sdir");
    TERMINAL = kAudioStreamPropertyTerminalType: code(b"term");
    STARTING_CHANNEL = kAudioStreamPropertyStartingChannel: code(b"schn");
    LATENCY = kAudioStreamPropertyLatency: code(b"ltnc");
    VIRTUAL_FORMAT = kAudioStreamPropertyVirtualFormat: code(b"sfmt");
    VIRTUAL_FORMATS = kAudioStreamPropertyAvailableVirtualFormats: code(b"sfma");
    PHYSICAL_FORMAT = kAudioStreamPropertyPhysicalFormat: code(b"pft ");
    PHYSICAL_FORMATS = kAudioStreamPropertyAvailablePhysicalFormats: code(b"pfta");
}

constants! {
    /// Phases of an I/O cycle.
    operation: u32;
    THREAD = kAudioServerPlugInIOOperationThread: code(b"thrd");
    CYCLE = kAudioServerPlugInIOOperationCycle: code(b"cycl");
    READ_INPUT = kAudioServerPlugInIOOperationReadInput: code(b"read");
    CONVERT_INPUT = kAudioServerPlugInIOOperationConvertInput: code(b"cinp");
    PROCESS_INPUT = kAudioServerPlugInIOOperationProcessInput: code(b"pinp");
    PROCESS_OUTPUT = kAudioServerPlugInIOOperationProcessOutput: code(b"pout");
    MIX_OUTPUT = kAudioServerPlugInIOOperationMixOutput: code(b"mixo");
    PROCESS_MIX = kAudioServerPlugInIOOperationProcessMix: code(b"pmix");
    CONVERT_MIX = kAudioServerPlugInIOOperationConvertMix: code(b"cmix");
    WRITE_MIX = kAudioServerPlugInIOOperationWriteMix: code(b"rite");
}

constants! {
    /// Values that some of the properties have.
    value: u32;
    NO_OBJECT = kAudioObjectUnknown: 0;
    PLUG_IN_OBJECT = kAudioObjectPlugInObject: 1;
    HOST_CLIENT = kAudioServerPlugInHostClientID: 0;
    TRANSPORT_VIRTUAL = kAudioDeviceTransportTypeVirtual: code(b"virt");
    CLOCK_RAW = kAudioDeviceClockAlgorithmRaw: code(b"raww");
    TERMINAL_MICROPHONE = kAudioStreamTerminalTypeMicrophone: code(b"micr");
    TERMINAL_LINE = kAudioStreamTerminalTypeLine: code(b"line");
    FORMAT_LINEAR_PCM = kAudioFormatLinearPCM: code(b"lpcm");
    FORMAT_IS_FLOAT = kAudioFormatFlagIsFloat: 1;
    FORMAT_IS_PACKED = kAudioFormatFlagIsPacked: 8;
    LAYOUT_BY_DESCRIPTIONS = kAudioChannelLayoutTag_UseChannelDescriptions: 0;
    LABEL_MONO = kAudioChannelLabel_Mono: 42;
    TIME_HAS_SAMPLES = kAudioTimeStampSampleTimeValid: 1;
    TIME_HAS_HOST = kAudioTimeStampHostTimeValid: 2;
}

/// `CFUUIDBytes`: names a type of plug-in or an interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Uuid(pub [u8; 16]);

/// `kAudioServerPlugInTypeUUID`: what the factory is asked to make.
pub const DRIVER_TYPE: Uuid = Uuid([
    0x44, 0x3A, 0xBA, 0xB8, 0xE7, 0xB3, 0x49, 0x1A, 0xB9, 0x85, 0xBE, 0xB9, 0x18, 0x70, 0x30, 0xDB,
]);

/// `kAudioServerPlugInDriverInterfaceUUID`: stands for the functions of [`Interface`].
pub const DRIVER_INTERFACE: Uuid = Uuid([
    0xEE, 0xA5, 0x77, 0x3D, 0xCC, 0x43, 0x49, 0xF1, 0x8E, 0x00, 0x8F, 0x96, 0xE7, 0xD2, 0x3B, 0x17,
]);

/// `IUnknownUUID`: stands for the first functions of [`Interface`], which every plug-in has.
pub const UNKNOWN_INTERFACE: Uuid = Uuid([
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
]);

/// `AudioObjectPropertyAddress`: a property of an object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Address {
    pub selector: u32,
    pub scope: u32,
    pub element: u32,
}

/// `AudioStreamBasicDescription`: how samples are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Format {
    pub sample_rate: f64,
    pub format: u32,
    pub flags: u32,
    pub bytes_per_packet: u32,
    pub frames_per_packet: u32,
    pub bytes_per_frame: u32,
    pub channels: u32,
    pub bits_per_channel: u32,
    pub reserved: u32,
}

/// `AudioValueRange`: here, sample rates.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Range {
    pub minimum: f64,
    pub maximum: f64,
}

/// `AudioStreamRangedDescription`: a format with the sample rates that it can have.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct RangedFormat {
    pub format: Format,
    pub sample_rates: Range,
}

/// `AudioChannelDescription`: what a channel is meant for.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Channel {
    pub label: u32,
    pub flags: u32,
    pub coordinates: [f32; 3],
}

/// `AudioChannelLayout` with room for one channel.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
pub struct Layout {
    pub tag: u32,
    pub bitmap: u32,
    pub count: u32,
    pub channels: [Channel; 1],
}

/// `SMPTETime`: only here because a [`TimeStamp`] has one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Smpte {
    pub subframes: i16,
    pub subframe_divisor: i16,
    pub counter: u32,
    pub kind: u32,
    pub flags: u32,
    pub hours: i16,
    pub minutes: i16,
    pub seconds: i16,
    pub frames: i16,
}

/// `AudioTimeStamp`: a moment as sample time and as host time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct TimeStamp {
    pub sample_time: f64,
    pub host_time: u64,
    pub rate_scalar: f64,
    pub word_clock_time: u64,
    pub smpte: Smpte,
    pub flags: u32,
    pub reserved: u32,
}

/// `AudioServerPlugInIOCycleInfo`: when the samples of an I/O cycle are heard or were taken.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Cycle {
    pub counter: u64,
    pub nominal_frames: u32,
    pub current_time: TimeStamp,
    pub input_time: TimeStamp,
    pub output_time: TimeStamp,
    pub main_ticks_per_frame: f64,
    pub device_ticks_per_frame: f64,
}

/// `struct __CFAllocator`, only ever seen by pointer, like the types that follow.
#[derive(Debug)]
pub enum CfAllocator {}
/// `struct __CFUUID`
#[derive(Debug)]
pub enum CfUuid {}
/// `struct __CFDictionary`
#[derive(Debug)]
pub enum CfDictionary {}
/// `AudioServerPlugInHostInterface`: what a driver may ask of Core Audio. This one never needs to,
/// because nothing about its devices ever changes.
#[derive(Debug)]
pub enum Host {}
/// `AudioServerPlugInClientInfo`: who uses a device. This driver treats all alike.
#[derive(Debug)]
pub enum Client {}

/// `AudioServerPlugInDriverRef`: how Core Audio names the driver to the driver.
pub type DriverRef = *mut *mut Interface;

/// `CFPlugInFactoryFunction`: makes a driver.
pub type Factory = unsafe extern "C" fn(*const CfAllocator, *const CfUuid) -> *mut c_void;

/// `AudioServerPlugInDriverInterface`: the functions of a driver, in the order of the header.
#[derive(Debug)]
#[repr(C)]
pub struct Interface {
    /// A pointer that is always null.
    pub reserved: usize,
    pub query_interface: unsafe extern "C" fn(*mut c_void, Uuid, *mut *mut c_void) -> i32,
    pub add_ref: unsafe extern "C" fn(*mut c_void) -> u32,
    pub release: unsafe extern "C" fn(*mut c_void) -> u32,
    pub initialize: unsafe extern "C" fn(DriverRef, *const Host) -> Status,
    pub create_device: unsafe extern "C" fn(
        DriverRef,
        *const CfDictionary,
        *const Client,
        device: *mut ObjectId,
    ) -> Status,
    pub destroy_device: unsafe extern "C" fn(DriverRef, device: ObjectId) -> Status,
    pub add_device_client:
        unsafe extern "C" fn(DriverRef, device: ObjectId, *const Client) -> Status,
    pub remove_device_client:
        unsafe extern "C" fn(DriverRef, device: ObjectId, *const Client) -> Status,
    pub perform_configuration_change:
        unsafe extern "C" fn(DriverRef, device: ObjectId, action: u64, *mut c_void) -> Status,
    pub abort_configuration_change:
        unsafe extern "C" fn(DriverRef, device: ObjectId, action: u64, *mut c_void) -> Status,
    pub has_property: unsafe extern "C" fn(DriverRef, ObjectId, process: i32, *const Address) -> u8,
    pub is_property_settable: unsafe extern "C" fn(
        DriverRef,
        ObjectId,
        process: i32,
        *const Address,
        settable: *mut u8,
    ) -> Status,
    pub get_property_data_size: unsafe extern "C" fn(
        DriverRef,
        ObjectId,
        process: i32,
        *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> Status,
    pub get_property_data: unsafe extern "C" fn(
        DriverRef,
        ObjectId,
        process: i32,
        *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        room: u32,
        size: *mut u32,
        data: *mut c_void,
    ) -> Status,
    pub set_property_data: unsafe extern "C" fn(
        DriverRef,
        ObjectId,
        process: i32,
        *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> Status,
    pub start_io: unsafe extern "C" fn(DriverRef, device: ObjectId, client: u32) -> Status,
    pub stop_io: unsafe extern "C" fn(DriverRef, device: ObjectId, client: u32) -> Status,
    pub get_zero_time_stamp: unsafe extern "C" fn(
        DriverRef,
        device: ObjectId,
        client: u32,
        sample_time: *mut f64,
        host_time: *mut u64,
        seed: *mut u64,
    ) -> Status,
    pub will_do_io_operation: unsafe extern "C" fn(
        DriverRef,
        device: ObjectId,
        client: u32,
        operation: u32,
        will_do: *mut u8,
        in_place: *mut u8,
    ) -> Status,
    pub begin_io_operation: unsafe extern "C" fn(
        DriverRef,
        device: ObjectId,
        client: u32,
        operation: u32,
        frames: u32,
        *const Cycle,
    ) -> Status,
    pub do_io_operation: unsafe extern "C" fn(
        DriverRef,
        device: ObjectId,
        stream: ObjectId,
        client: u32,
        operation: u32,
        frames: u32,
        *const Cycle,
        main: *mut c_void,
        secondary: *mut c_void,
    ) -> Status,
    pub end_io_operation: unsafe extern "C" fn(
        DriverRef,
        device: ObjectId,
        client: u32,
        operation: u32,
        frames: u32,
        *const Cycle,
    ) -> Status,
}
