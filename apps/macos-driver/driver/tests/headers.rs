//! Compares `abi`, which is written by hand, with Apple's headers: the test writes a C file full
//! of assertions, derived from the Rust types, and has clang compile it for both kinds of Macs.
//!
//! On a Mac this runs by itself. Elsewhere it takes clang and a copy of the macOS SDK, whose path
//! is in `QUELL_MACOS_SDK`; without one, there is nothing to compare with.

use quell_microphone::abi::{self, *};
use quell_microphone::clock::Timebase;
use std::ffi::c_void;
use std::io::Write;
use std::mem::offset_of;
use std::process::{Command, Stdio};

/// A type as C spells it.
trait InC {
    fn in_c() -> String;
}

macro_rules! in_c {
    ($($rust:ty = $c:literal,)*) => {
        $(impl InC for $rust {
            fn in_c() -> String {
                $c.to_owned()
            }
        })*
    };
}

in_c! {
    u8 = "unsigned char",
    i16 = "short",
    i32 = "int",
    u32 = "unsigned int",
    u64 = "unsigned long long",
    f32 = "float",
    f64 = "double",
    c_void = "void",
    Uuid = "CFUUIDBytes",
    Address = "AudioObjectPropertyAddress",
    Format = "AudioStreamBasicDescription",
    Range = "AudioValueRange",
    Smpte = "SMPTETime",
    TimeStamp = "AudioTimeStamp",
    Cycle = "AudioServerPlugInIOCycleInfo",
    Client = "AudioServerPlugInClientInfo",
    Host = "AudioServerPlugInHostInterface",
    Interface = "AudioServerPlugInDriverInterface",
    CfAllocator = "struct __CFAllocator",
    CfDictionary = "struct __CFDictionary",
    CfUuid = "struct __CFUUID",
}

impl<T: InC> InC for *const T {
    fn in_c() -> String {
        format!("const {} *", T::in_c())
    }
}

impl<T: InC> InC for *mut T {
    fn in_c() -> String {
        format!("{} *", T::in_c())
    }
}

impl<T: InC, const N: usize> InC for [T; N] {
    fn in_c() -> String {
        format!("{} [{N}]", T::in_c())
    }
}

macro_rules! functions_in_c {
    ($(($($argument:ident)*))*) => {
        $(impl<R: InC, $($argument: InC),*> InC for unsafe extern "C" fn($($argument),*) -> R {
            fn in_c() -> String {
                let arguments: &[String] = &[$($argument::in_c()),*];
                format!("{} (*)({})", R::in_c(), arguments.join(", "))
            }
        })*
    };
}

functions_in_c! {
    (A) (A B) (A B C) (A B C D) (A B C D E) (A B C D E F) (A B C D E F G) (A B C D E F G H)
    (A B C D E F G H I)
}

/// What is known about a field from the function that takes it out of its structure.
fn field<T, F: InC>(_: fn(&T) -> &F) -> (usize, String) {
    (size_of::<F>(), F::in_c())
}

struct Assertions(String);

impl Assertions {
    fn add(&mut self, condition: &str, what: &str) {
        self.0 += &format!("_Static_assert({condition}, \"{what}\");\n");
    }

    fn constants(&mut self, constants: &[(&str, u32)]) {
        for (name, value) in constants {
            self.add(&format!("(UInt32)({name}) == {value}u"), name);
        }
    }

    fn size(&mut self, name: &str, size: usize) {
        self.add(
            &format!("sizeof({name}) == {size}"),
            &format!("size of {name}"),
        );
    }

    fn field(&mut self, structure: &str, name: &str, offset: usize, (size, kind): (usize, String)) {
        let what = format!("{structure}.{name}");
        let value = format!("(({structure} *)0)->{name}");
        self.add(
            &format!("offsetof({structure}, {name}) == {offset}"),
            &format!("place of {what}"),
        );
        self.add(
            &format!("sizeof({value}) == {size}"),
            &format!("size of {what}"),
        );
        let is_same = format!("__builtin_types_compatible_p(__typeof__({value}), {kind})");
        self.add(&is_same, &format!("type of {what}"));
    }

    fn uuid(&mut self, name: &str, uuid: Uuid) {
        let halves = uuid.0.as_chunks::<8>().0;
        let (high, low) = (u64::from_be_bytes(halves[0]), u64::from_be_bytes(halves[1]));
        let value = format!("((unsigned __int128){high:#x}ull << 64 | {low:#x}ull)");
        self.add(&format!("{name} == {value}"), name);
    }
}

macro_rules! structure {
    ($assertions:ident, $rust:ident = $c:ident { $($field:ident = $name:ident,)* }) => {
        $assertions.size(stringify!($c), size_of::<$rust>());
        $($assertions.field(
            stringify!($c),
            stringify!($name),
            offset_of!($rust, $field),
            field(|structure: &$rust| &structure.$field),
        );)*
    };
}

fn assertions() -> String {
    let mut all = Assertions(String::new());

    let errors: Vec<_> = error::ALL
        .iter()
        .map(|&(name, value)| (name, value as u32))
        .collect();
    all.constants(&errors);
    for constants in [
        class::ALL,
        scope::ALL,
        element::ALL,
        object::ALL,
        plug_in::ALL,
        device::ALL,
        stream::ALL,
        operation::ALL,
        value::ALL,
    ] {
        all.constants(constants);
    }
    all.uuid("kAudioServerPlugInTypeUUID", DRIVER_TYPE);
    all.uuid("kAudioServerPlugInDriverInterfaceUUID", DRIVER_INTERFACE);
    all.uuid("IUnknownUUID", UNKNOWN_INTERFACE);

    all.size("CFUUIDBytes", size_of::<Uuid>());
    structure!(all, Timebase = mach_timebase_info_data_t {
        numerator = numer,
        denominator = denom,
    });
    structure!(all, Address = AudioObjectPropertyAddress {
        selector = mSelector,
        scope = mScope,
        element = mElement,
    });
    structure!(all, Format = AudioStreamBasicDescription {
        sample_rate = mSampleRate,
        format = mFormatID,
        flags = mFormatFlags,
        bytes_per_packet = mBytesPerPacket,
        frames_per_packet = mFramesPerPacket,
        bytes_per_frame = mBytesPerFrame,
        channels = mChannelsPerFrame,
        bits_per_channel = mBitsPerChannel,
        reserved = mReserved,
    });
    structure!(all, Range = AudioValueRange {
        minimum = mMinimum,
        maximum = mMaximum,
    });
    structure!(all, RangedFormat = AudioStreamRangedDescription {
        format = mFormat,
        sample_rates = mSampleRateRange,
    });
    structure!(all, Channel = AudioChannelDescription {
        label = mChannelLabel,
        flags = mChannelFlags,
        coordinates = mCoordinates,
    });
    all.size("AudioChannelLayout", size_of::<Layout>());
    for (name, offset) in [
        ("mChannelLayoutTag", offset_of!(Layout, tag)),
        ("mChannelBitmap", offset_of!(Layout, bitmap)),
        ("mNumberChannelDescriptions", offset_of!(Layout, count)),
        ("mChannelDescriptions", offset_of!(Layout, channels)),
    ] {
        all.add(
            &format!("offsetof(AudioChannelLayout, {name}) == {offset}"),
            name,
        );
    }
    structure!(all, Smpte = SMPTETime {
        subframes = mSubframes,
        subframe_divisor = mSubframeDivisor,
        counter = mCounter,
        kind = mType,
        flags = mFlags,
        hours = mHours,
        minutes = mMinutes,
        seconds = mSeconds,
        frames = mFrames,
    });
    structure!(all, TimeStamp = AudioTimeStamp {
        sample_time = mSampleTime,
        host_time = mHostTime,
        rate_scalar = mRateScalar,
        word_clock_time = mWordClockTime,
        smpte = mSMPTETime,
        flags = mFlags,
        reserved = mReserved,
    });
    structure!(all, Cycle = AudioServerPlugInIOCycleInfo {
        counter = mIOCycleCounter,
        nominal_frames = mNominalIOBufferFrameSize,
        current_time = mCurrentTime,
        input_time = mInputTime,
        output_time = mOutputTime,
        main_ticks_per_frame = mMasterHostTicksPerFrame,
        device_ticks_per_frame = mDeviceHostTicksPerFrame,
    });

    let (size, _) = field(|_: &()| &0_u64);
    all.add(
        &format!("sizeof(((AudioServerPlugInDriverInterface *)0)->_reserved) == {size}"),
        "",
    );
    let reserved = offset_of!(Interface, reserved);
    all.add(
        &format!("offsetof(AudioServerPlugInDriverInterface, _reserved) == {reserved}"),
        "",
    );
    structure!(all, Interface = AudioServerPlugInDriverInterface {
        query_interface = QueryInterface,
        add_ref = AddRef,
        release = Release,
        initialize = Initialize,
        create_device = CreateDevice,
        destroy_device = DestroyDevice,
        add_device_client = AddDeviceClient,
        remove_device_client = RemoveDeviceClient,
        perform_configuration_change = PerformDeviceConfigurationChange,
        abort_configuration_change = AbortDeviceConfigurationChange,
        has_property = HasProperty,
        is_property_settable = IsPropertySettable,
        get_property_data_size = GetPropertyDataSize,
        get_property_data = GetPropertyData,
        set_property_data = SetPropertyData,
        start_io = StartIO,
        stop_io = StopIO,
        get_zero_time_stamp = GetZeroTimeStamp,
        will_do_io_operation = WillDoIOOperation,
        begin_io_operation = BeginIOOperation,
        do_io_operation = DoIOOperation,
        end_io_operation = EndIOOperation,
    });
    let factory = Factory::in_c();
    let is_same = format!("__builtin_types_compatible_p(CFPlugInFactoryFunction, {factory})");
    all.add(&is_same, "CFPlugInFactoryFunction");
    all.0
}

/// The assertions with what they need around them.
fn source() -> String {
    // The UUIDs are macros that call a function. Read as numbers, they can be compared.
    let bytes: Vec<_> = (0..16).map(|index| format!("b{index}")).collect();
    let shifted: Vec<_> = (0..16)
        .map(|index| format!("((unsigned __int128)b{index} << {})", 8 * (15 - index)))
        .collect();
    let (bytes, value) = (bytes.join(", "), shifted.join(" | "));
    let assertions = assertions();
    format!(
        "#include <stddef.h>\n\
         #include <mach/mach_time.h>\n\
         #include <CoreFoundation/CFPlugInCOM.h>\n\
         #include <CoreAudio/AudioServerPlugIn.h>\n\
         #include <CoreAudio/AudioHardware.h>\n\
         #if __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000\n\
         #define mMasterHostTicksPerFrame mMainHostTicksPerFrame\n\
         #endif\n\
         #undef CFUUIDGetConstantUUIDWithBytes\n\
         #define CFUUIDGetConstantUUIDWithBytes(allocator, {bytes}) ({value})\n\
         {assertions}"
    )
}

fn sdk() -> Option<String> {
    if let Ok(path) = std::env::var("QUELL_MACOS_SDK") {
        return Some(path);
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let output = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output();
    Some(
        String::from_utf8(output.expect("xcrun runs").stdout)
            .expect("a path")
            .trim()
            .to_owned(),
    )
}

/// What clang has to say about `source`, nothing if all assertions hold.
fn complaints(sdk: &str, target: &str, source: &str) -> String {
    let mut clang = Command::new("clang")
        .args([
            "-target",
            target,
            "-isysroot",
            sdk,
            "-fblocks",
            "-fsyntax-only",
        ])
        .args([
            "-Wno-deprecated-declarations",
            "-ferror-limit=0",
            "-x",
            "c",
            "-",
        ])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("clang runs");
    clang
        .stdin
        .take()
        .expect("a pipe")
        .write_all(source.as_bytes())
        .expect("clang reads");
    let output = clang.wait_with_output().expect("clang ends");
    if output.status.success() {
        // Warnings do not count. Apple's headers may cause some with another version of clang.
        return String::new();
    }
    let errors = String::from_utf8_lossy(&output.stderr);
    format!("{}\n{errors}", output.status)
}

#[test]
#[cfg_attr(miri, ignore = "starts clang")]
fn the_types_and_constants_are_those_of_apples_headers() {
    let Some(sdk) = sdk() else {
        eprintln!("passed over: QUELL_MACOS_SDK does not name a macOS SDK");
        return;
    };
    let source = source();
    for target in ["arm64-apple-macos12", "x86_64-apple-macos12"] {
        assert_eq!(complaints(&sdk, target, &source), "", "for {target}");
        // Whether clang looks at the assertions at all: a wrong one has to be noticed.
        let wrong = source.clone() + "_Static_assert(kAudioObjectPropertyName == 1, \"canary\");\n";
        assert!(complaints(&sdk, target, &wrong).contains("canary"));
    }
    println!(
        "{} assertions hold",
        source.matches("_Static_assert").count()
    );
}

#[test]
fn the_factory_makes_what_the_property_list_says() {
    let list = include_str!("../Info.plist");
    let has = |text: &str| assert!(list.contains(text), "Info.plist lacks {text}");
    let [a, b, c, d, e] = [0..4, 4..6, 6..8, 8..10, 10..16].map(|range| {
        abi::DRIVER_TYPE.0[range]
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>()
    });
    has(&format!("<key>{a}-{b}-{c}-{d}-{e}</key>"));
    has("<string>quell_microphone_create</string>");
    has(&format!("<string>{}</string>", quell_microphone::BUNDLE_ID));
}
