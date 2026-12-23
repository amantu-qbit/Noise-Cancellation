//! What the driver tells Core Audio about its objects.

mod common;

use common::{check, global, take_text, with_uuid, Qualifier, Server};
use quell_microphone::abi::*;
use quell_microphone::{quell_microphone_create, DELAY, FEED_UID, MICROPHONE_NAME, MICROPHONE_UID};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr;

const PLUG_IN: ObjectId = value::PLUG_IN_OBJECT;

fn at(selector: u32, scope: u32) -> Address {
    Address {
        selector,
        scope,
        element: element::MAIN,
    }
}

/// How many objects of CoreFoundation nobody has released. On a Mac nobody counts.
fn objects() -> usize {
    #[cfg(target_os = "macos")]
    return 0;
    #[cfg(not(target_os = "macos"))]
    quell_microphone::system::objects()
}

#[test]
fn the_factory_makes_drivers_and_nothing_else() {
    // SAFETY: the factory may be called with null or any CFUUID.
    unsafe {
        assert!(quell_microphone_create(ptr::null(), ptr::null()).is_null());
        with_uuid(DRIVER_INTERFACE, |kind| {
            assert!(quell_microphone_create(ptr::null(), kind).is_null());
        });
    }
    Server::start();
}

#[test]
fn a_driver_has_two_interfaces_and_counts_references() {
    let server = Server::start();
    let (table, driver) = (server.table(), server.driver.cast::<c_void>());
    let mut found = ptr::null_mut();
    // SAFETY: the driver is a valid one, and `found` may be written to.
    unsafe {
        assert_eq!(
            (table.query_interface)(driver, UNKNOWN_INTERFACE, &mut found),
            0
        );
        assert_eq!(found, driver);
        assert_eq!(
            (table.query_interface)(driver, DRIVER_INTERFACE, &mut found),
            0
        );
        assert_eq!(found, driver);
        assert_eq!((table.add_ref)(driver), 4);

        let status = (table.query_interface)(driver, DRIVER_TYPE, &mut found);
        assert_eq!((status, found), (error::NO_INTERFACE, ptr::null_mut()));
        let status = (table.query_interface)(driver, DRIVER_INTERFACE, ptr::null_mut());
        assert_eq!(status, error::NO_POINTER);
        let status = (table.query_interface)(ptr::null_mut(), DRIVER_INTERFACE, &mut found);
        assert_eq!(status, error::NO_POINTER);

        // Even after one release too many there is a driver that answers.
        for left in [3, 2, 1, 0, 0] {
            assert_eq!((table.release)(driver), left);
        }
        assert_eq!((table.add_ref)(ptr::null_mut()), 0);
        assert_eq!((table.release)(ptr::null_mut()), 0);
    }
    assert!(server.has(PLUG_IN, global(object::CLASS)));
}

#[test]
fn the_plug_in_has_two_devices() {
    let server = Server::start();
    let number = |selector| server.value::<u32>(PLUG_IN, global(selector));
    assert_eq!(number(object::BASE_CLASS), Ok(class::OBJECT));
    assert_eq!(number(object::CLASS), Ok(class::PLUG_IN));
    assert_eq!(number(object::OWNER), Ok(value::NO_OBJECT));
    assert_eq!(
        server
            .text(PLUG_IN, global(object::MANUFACTURER))
            .as_deref(),
        Ok("Quell")
    );
    assert_eq!(
        server
            .text(PLUG_IN, global(plug_in::RESOURCE_BUNDLE))
            .as_deref(),
        Ok("")
    );
    let devices = vec![server.microphone, server.feed];
    assert_eq!(
        server.list(PLUG_IN, global(plug_in::DEVICES)),
        Ok(devices.clone())
    );
    assert_eq!(
        server.list(PLUG_IN, global(object::OWNED_OBJECTS)),
        Ok(devices)
    );

    assert_eq!(
        server.device_with_uid(MICROPHONE_UID),
        Ok(server.microphone)
    );
    assert_eq!(server.device_with_uid(FEED_UID), Ok(server.feed));
    // Not an error: the header wants "no object" for an answer.
    assert_eq!(
        server.device_with_uid("BuiltInMicrophoneDevice"),
        Ok(value::NO_OBJECT)
    );
    assert_eq!(objects(), 0);
}

#[test]
fn the_microphone_is_an_input_that_people_can_choose() {
    let server = Server::start();
    let device = server.microphone;
    let text = |selector| server.text(device, global(selector));
    assert_eq!(text(object::NAME).as_deref(), Ok(MICROPHONE_NAME));
    assert_eq!(text(object::MANUFACTURER).as_deref(), Ok("Quell"));
    assert_eq!(text(device::UID).as_deref(), Ok("QuellMicrophone"));
    assert_eq!(text(device::MODEL_UID).as_deref(), Ok("QuellMicrophone"));
    assert_eq!(
        text(object::FIRMWARE_VERSION).as_deref(),
        Ok(env!("CARGO_PKG_VERSION"))
    );
    // This is where the app finds the version, for Core Audio does not pass on the other one.
    assert_eq!(
        server
            .text(server.feed, global(device::MODEL_UID))
            .as_deref(),
        Ok(concat!("QuellMicrophoneFeed ", env!("CARGO_PKG_VERSION")))
    );

    let number = |selector, scope| server.value::<u32>(device, at(selector, scope));
    assert_eq!(number(device::IS_HIDDEN, scope::GLOBAL), Ok(0));
    assert_eq!(number(device::CAN_BE_DEFAULT, scope::INPUT), Ok(1));
    assert_eq!(number(device::CAN_BE_DEFAULT, scope::OUTPUT), Ok(0));
    assert_eq!(number(device::CAN_BE_SYSTEM_DEFAULT, scope::INPUT), Ok(0));
    assert_eq!(number(device::CAN_BE_SYSTEM_DEFAULT, scope::OUTPUT), Ok(0));
    assert_eq!(number(device::LATENCY, scope::INPUT), Ok(DELAY));
    assert_eq!(number(device::LATENCY, scope::OUTPUT), Ok(0));

    let streams = |scope| server.list::<ObjectId>(device, at(device::STREAMS, scope));
    let input = streams(scope::INPUT).expect("streams");
    assert_eq!(input.len(), 1);
    assert_eq!(streams(scope::GLOBAL), Ok(input.clone()));
    assert_eq!(streams(scope::OUTPUT), Ok(vec![]));
    let number = |selector| server.value::<u32>(input[0], global(selector));
    assert_eq!(number(stream::DIRECTION), Ok(1));
    assert_eq!(number(stream::TERMINAL), Ok(value::TERMINAL_MICROPHONE));
    assert_eq!(objects(), 0);
}

#[test]
fn the_feed_is_a_hidden_output_that_nobody_can_choose() {
    let server = Server::start();
    let device = server.feed;
    let number = |selector, scope| server.value::<u32>(device, at(selector, scope));
    assert_eq!(number(device::IS_HIDDEN, scope::GLOBAL), Ok(1));
    for scope in [scope::INPUT, scope::OUTPUT] {
        assert_eq!(number(device::CAN_BE_DEFAULT, scope), Ok(0));
        assert_eq!(number(device::CAN_BE_SYSTEM_DEFAULT, scope), Ok(0));
        assert_eq!(number(device::LATENCY, scope), Ok(0));
    }
    let streams = |scope| server.list::<ObjectId>(device, at(device::STREAMS, scope));
    assert_eq!(streams(scope::INPUT), Ok(vec![]));
    let output = streams(scope::OUTPUT).expect("streams");
    assert_eq!(output.len(), 1);
    assert_eq!(
        server.value::<u32>(output[0], global(stream::DIRECTION)),
        Ok(0)
    );
    // The microphone does not give it away.
    let related = server.list(server.microphone, global(device::RELATED_DEVICES));
    assert_eq!(related, Ok(vec![server.microphone]));
}

#[test]
fn both_devices_have_one_channel_of_floats_at_48_khz() {
    let server = Server::start();
    for device in [server.microphone, server.feed] {
        let rates = Range {
            minimum: 48_000.0,
            maximum: 48_000.0,
        };
        assert_eq!(
            server.value(device, global(device::SAMPLE_RATE)),
            Ok(48_000.0)
        );
        assert_eq!(
            server.list(device, global(device::SAMPLE_RATES)),
            Ok(vec![rates])
        );
        assert_eq!(
            server.list::<ObjectId>(device, global(device::CONTROLS)),
            Ok(vec![])
        );

        let stream = server
            .list::<ObjectId>(device, global(device::STREAMS))
            .expect("streams")[0];
        assert_eq!(server.value(stream, global(object::OWNER)), Ok(device));
        assert_eq!(
            server.value(stream, global(stream::STARTING_CHANNEL)),
            Ok(1)
        );
        assert_eq!(server.value(stream, global(stream::IS_ACTIVE)), Ok(1));
        let format = Format {
            sample_rate: 48_000.0,
            format: code(b"lpcm"),
            // Floats, packed, in the byte order of the machine and interleaved.
            flags: 9,
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels: 1,
            bits_per_channel: 32,
            reserved: 0,
        };
        for selector in [stream::VIRTUAL_FORMAT, stream::PHYSICAL_FORMAT] {
            assert_eq!(server.value(stream, global(selector)), Ok(format));
        }
        for selector in [stream::VIRTUAL_FORMATS, stream::PHYSICAL_FORMATS] {
            let formats = vec![RangedFormat {
                format,
                sample_rates: rates,
            }];
            assert_eq!(server.list(stream, global(selector)), Ok(formats));
        }
    }
    let channels = at(device::STEREO_CHANNELS, scope::INPUT);
    assert_eq!(server.value(server.microphone, channels), Ok([1, 1]));
    assert!(!server.has(server.feed, channels));
    let layout =
        server.value::<Layout>(server.microphone, at(device::CHANNEL_LAYOUT, scope::INPUT));
    let layout = layout.expect("a layout");
    assert_eq!(
        (layout.tag, layout.count, layout.channels[0].label),
        (0, 1, value::LABEL_MONO)
    );
}

#[test]
fn setting_what_is_already_so_works_and_nothing_else_does() {
    let server = Server::start();
    let device = server.microphone;
    let rate = global(device::SAMPLE_RATE);
    assert_eq!(server.is_settable(device, rate), Ok(true));
    assert_eq!(server.set(device, rate, &48_000.0), Ok(()));
    assert_eq!(
        server.set(device, rate, &44_100.0),
        Err(error::UNSUPPORTED_FORMAT)
    );
    assert_eq!(
        server.set(device, rate, &48_000_f32),
        Err(error::BAD_PROPERTY_SIZE)
    );

    let stream = server
        .list::<ObjectId>(device, global(device::STREAMS))
        .expect("streams")[0];
    let address = global(stream::VIRTUAL_FORMAT);
    let format = server.value::<Format>(stream, address).expect("a format");
    assert_eq!(server.is_settable(stream, address), Ok(true));
    assert_eq!(server.set(stream, address, &format), Ok(()));
    let stereo = Format {
        channels: 2,
        bytes_per_frame: 8,
        bytes_per_packet: 8,
        ..format
    };
    assert_eq!(
        server.set(stream, address, &stereo),
        Err(error::UNSUPPORTED_FORMAT)
    );

    let hidden = global(device::IS_HIDDEN);
    assert_eq!(server.is_settable(device, hidden), Ok(false));
    assert_eq!(
        server.set(device, hidden, &1_u32),
        Err(error::UNSUPPORTED_OPERATION)
    );
    let name = global(object::NAME);
    assert_eq!(
        server.set(device, name, &ptr::null::<c_void>()),
        Err(error::UNSUPPORTED_OPERATION)
    );
    assert_eq!(
        server.set(device, global(code(b"volm")), &1.0_f32),
        Err(error::UNKNOWN_PROPERTY)
    );
    assert_eq!(server.set(99, rate, &48_000.0), Err(error::BAD_OBJECT));

    // Nothing can be changed, so no change was ever asked for that could be carried out.
    let table = server.table();
    for change in [
        table.perform_configuration_change,
        table.abort_configuration_change,
    ] {
        // SAFETY: the driver is a valid one, and the information is its own business.
        unsafe {
            let status = change(server.driver, device, 44_100, ptr::null_mut());
            assert_eq!(status, error::UNSUPPORTED_OPERATION);
            assert_eq!(
                change(server.driver, 99, 0, ptr::null_mut()),
                error::BAD_DEVICE
            );
        }
    }
    assert_eq!(server.value(device, rate), Ok(48_000.0));
}

#[test]
fn owned_objects_can_be_asked_for_by_class() {
    let server = Server::start();
    let owned = |object, scope, classes: &[u32]| {
        let address = at(object::OWNED_OBJECTS, scope);
        server
            .list_for::<ObjectId>(object, address, Qualifier::of(classes))
            .expect("a list")
            .len()
    };
    assert_eq!(owned(PLUG_IN, scope::GLOBAL, &[class::DEVICE]), 2);
    // Devices are objects as well.
    assert_eq!(
        owned(PLUG_IN, scope::GLOBAL, &[class::STREAM, class::OBJECT]),
        2
    );
    assert_eq!(owned(PLUG_IN, scope::GLOBAL, &[class::STREAM]), 0);
    assert_eq!(owned(server.microphone, scope::GLOBAL, &[class::STREAM]), 1);
    assert_eq!(owned(server.microphone, scope::GLOBAL, &[class::DEVICE]), 0);
    assert_eq!(owned(server.microphone, scope::INPUT, &[]), 1);
    assert_eq!(owned(server.microphone, scope::OUTPUT, &[]), 0);
    let address = global(object::OWNED_OBJECTS);
    let half = Qualifier {
        size: 6,
        ..Qualifier::of(&[class::DEVICE, class::STREAM])
    };
    assert_eq!(
        server.size(PLUG_IN, address, half),
        Err(error::BAD_PROPERTY_SIZE)
    );
    let nowhere = Qualifier {
        data: ptr::null(),
        size: 4,
    };
    assert_eq!(
        server.size(PLUG_IN, address, nowhere),
        Err(error::ILLEGAL_OPERATION)
    );
}

#[test]
fn a_uid_has_to_be_a_text() {
    let server = Server::start();
    let address = global(plug_in::DEVICE_WITH_UID);
    let ask = |qualifier| server.value_for::<ObjectId>(PLUG_IN, address, qualifier);
    assert_eq!(ask(Qualifier::NONE), Err(error::BAD_PROPERTY_SIZE));
    assert_eq!(ask(Qualifier::of(&[0_u32])), Err(error::BAD_PROPERTY_SIZE));
    assert_eq!(
        ask(Qualifier::of(&[ptr::null::<c_void>()])),
        Err(error::ILLEGAL_OPERATION)
    );
    assert_eq!(
        ask(Qualifier {
            data: ptr::null(),
            size: 8
        }),
        Err(error::ILLEGAL_OPERATION)
    );
}

/// Asks every object for every property on every side, and compares the answers of the functions
/// with each other. They have to agree on what there is and how large it is.
#[test]
fn all_functions_agree_about_every_property() {
    let server = Server::start();
    let lists = [object::ALL, plug_in::ALL, device::ALL, stream::ALL];
    let mut selectors: Vec<u32> = lists
        .concat()
        .iter()
        .map(|&(_, selector)| selector)
        .collect();
    selectors.extend([0, u32::MAX, code(b"volm"), code(b"mute"), code(b"****")]);
    let mut scopes: Vec<u32> = scope::ALL.iter().map(|&(_, scope)| scope).collect();
    scopes.extend([0, code(b"abcd")]);
    let mut elements = vec![element::MAIN, 1, 2, element::ANY];
    if cfg!(miri) {
        // It is slow, and looks at how the answers are made rather than at what they are.
        scopes = vec![scope::GLOBAL, scope::INPUT];
        elements = vec![element::MAIN];
    }
    let uid = quell_microphone::system::Object::text(FEED_UID)
        .expect("a text")
        .into_raw();

    let mut found = 0;
    for scope in scopes {
        for (&selector, &element) in selectors
            .iter()
            .flat_map(|s| elements.iter().map(move |e| (s, e)))
        {
            for object in (0..8).chain([u32::MAX]) {
                let address = Address {
                    selector,
                    scope,
                    element,
                };
                let qualifier = match selector {
                    plug_in::DEVICE_WITH_UID => Qualifier::of(std::slice::from_ref(&uid)),
                    _ => Qualifier::NONE,
                };
                if server.has(object, address) {
                    assert_eq!(element, element::MAIN);
                    answers_are_consistent(&server, object, address, qualifier);
                    found += 1;
                } else {
                    let exists = (1..=5).contains(&object);
                    let expected = if exists {
                        error::UNKNOWN_PROPERTY
                    } else {
                        error::BAD_OBJECT
                    };
                    let room = &mut [MaybeUninit::uninit(); 64];
                    assert_eq!(server.is_settable(object, address), Err(expected));
                    assert_eq!(server.size(object, address, qualifier), Err(expected));
                    assert_eq!(server.get(object, address, qualifier, room), Err(expected));
                    assert_eq!(server.set(object, address, &0_u32), Err(expected));
                }
            }
        }
    }
    // SAFETY: the text is still ours.
    unsafe { take_text(uid) };
    assert!(
        found > 100,
        "{found} properties are too few to mean anything"
    );
    assert_eq!(objects(), 0);
}

fn answers_are_consistent(
    server: &Server,
    object: ObjectId,
    address: Address,
    qualifier: Qualifier,
) {
    const UNTOUCHED: u8 = 0xA5;
    let what = format!(
        "{} of {object}",
        String::from_utf8_lossy(&address.selector.to_be_bytes())
    );
    server.is_settable(object, address).expect(&what);
    let size = server.size(object, address, qualifier).expect(&what);
    let is_object = [
        object::NAME,
        object::MANUFACTURER,
        object::FIRMWARE_VERSION,
        plug_in::RESOURCE_BUNDLE,
        device::UID,
        device::MODEL_UID,
        device::ICON,
    ]
    .contains(&address.selector);

    for room in [0, 1, size.saturating_sub(1), size, size + 1, 200] {
        let mut bytes = [MaybeUninit::new(UNTOUCHED); 200];
        let result = server.get(object, address, qualifier, &mut bytes[..room]);
        match result {
            Ok(used) if room >= size => assert_eq!(used, size, "{what}"),
            // Lists are cut off after whole items.
            Ok(used) => assert!(used <= room && used % 4 == 0, "{what}"),
            Err(status) => {
                assert!(room < size, "{what} fails with {status} in {room} bytes");
                assert_eq!(status, error::BAD_PROPERTY_SIZE, "{what}");
            }
        }
        let used = result.unwrap_or(0);
        if is_object && used > 0 {
            // SAFETY: the driver has put a pointer here, to an object that belongs to us.
            unsafe { take_text(bytes.as_ptr().cast::<*const c_void>().read_unaligned()) };
        }
        for byte in &bytes[used..] {
            // SAFETY: all bytes were set to begin with.
            assert_eq!(
                unsafe { byte.assume_init() },
                UNTOUCHED,
                "{what} in {room} bytes"
            );
        }
    }
}

/// The questions of Firefox about a microphone, as `cubeb-coreaudio-rs` asks them: those about the
/// device on the side of the input, those about the stream without one.
#[test]
fn a_call_app_gets_answers_on_the_side_that_it_uses() {
    let server = Server::start();
    let device = server.microphone;
    let input = |selector| at(selector, scope::INPUT);
    for selector in [
        device::UID,
        device::MODEL_UID,
        object::NAME,
        object::MANUFACTURER,
    ] {
        assert!(!server
            .text(device, input(selector))
            .expect("a text")
            .is_empty());
    }
    assert_eq!(
        server.value(device, input(device::TRANSPORT)),
        Ok(value::TRANSPORT_VIRTUAL)
    );
    assert_eq!(server.value(device, input(device::CLOCK_DOMAIN)), Ok(0));
    assert_eq!(server.value(device, input(device::IS_ALIVE)), Ok(1));
    assert_eq!(
        server.value(device, input(device::SAMPLE_RATE)),
        Ok(48_000.0)
    );
    assert_eq!(
        server
            .list::<Range>(device, input(device::SAMPLE_RATES))
            .map(|r| r.len()),
        Ok(1)
    );
    // It refuses layouts that are smaller than one with room for a channel.
    let size = server.size(device, input(device::CHANNEL_LAYOUT), Qualifier::NONE);
    assert_eq!(size, Ok(size_of::<Layout>()));
    // It takes only streams whose numbers come after that of their device.
    let streams = server
        .list::<ObjectId>(device, input(device::STREAMS))
        .expect("streams");
    assert!(streams[0] > device && !(device..streams[0]).contains(&server.feed));
    assert_eq!(server.value(streams[0], global(stream::LATENCY)), Ok(0));
}

#[test]
fn missing_pointers_are_errors() {
    let server = Server::start();
    let (table, driver) = (server.table(), server.driver);
    let address = global(device::SAMPLE_RATE);
    let (device, nothing) = (server.microphone, ptr::null());
    let (mut size, mut rate, mut settable) = (0, 0.0_f64, 0);
    let data = ptr::from_mut(&mut rate).cast::<c_void>();
    let illegal = error::ILLEGAL_OPERATION;
    // SAFETY: every pointer is null or valid, which is all that the functions ask for.
    unsafe {
        assert_eq!((table.has_property)(driver, device, 0, ptr::null()), 0);
        assert_eq!(
            (table.has_property)(ptr::null_mut(), device, 0, &address),
            0
        );
        let settable_at = table.is_property_settable;
        assert_eq!(
            settable_at(driver, device, 0, ptr::null(), &mut settable),
            illegal
        );
        assert_eq!(
            settable_at(driver, device, 0, &address, ptr::null_mut()),
            illegal
        );
        let size_of = table.get_property_data_size;
        assert_eq!(
            size_of(driver, device, 0, ptr::null(), 0, nothing, &mut size),
            illegal
        );
        assert_eq!(
            size_of(driver, device, 0, &address, 0, nothing, ptr::null_mut()),
            illegal
        );
        let get = table.get_property_data;
        assert_eq!(
            get(
                driver,
                device,
                0,
                ptr::null(),
                0,
                nothing,
                8,
                &mut size,
                data
            ),
            illegal
        );
        let status = get(
            driver,
            device,
            0,
            &address,
            0,
            nothing,
            8,
            ptr::null_mut(),
            data,
        );
        assert_eq!(status, illegal);
        let status = get(
            driver,
            device,
            0,
            &address,
            0,
            nothing,
            8,
            &mut size,
            ptr::null_mut(),
        );
        assert_eq!(status, illegal);
        let set = table.set_property_data;
        assert_eq!(
            set(driver, device, 0, ptr::null(), 0, nothing, 8, data),
            illegal
        );
        assert_eq!(
            set(driver, device, 0, &address, 0, nothing, 8, ptr::null()),
            illegal
        );
        assert_eq!(
            (table.initialize)(ptr::null_mut(), ptr::null()),
            error::BAD_OBJECT
        );
    }
    assert_eq!((size, rate, settable), (0, 0.0, 0));
}

#[test]
fn devices_are_neither_made_nor_destroyed_and_know_their_clients() {
    let server = Server::start();
    let (table, driver, mut device) = (server.table(), server.driver, 0);
    // SAFETY: the driver is a valid one and looks neither at descriptions nor at clients.
    unsafe {
        let status = (table.create_device)(driver, ptr::null(), ptr::null(), &mut device);
        assert_eq!(check(status), Err(error::UNSUPPORTED_OPERATION));
        let status = (table.destroy_device)(driver, server.microphone);
        assert_eq!(check(status), Err(error::UNSUPPORTED_OPERATION));
        for function in [table.add_device_client, table.remove_device_client] {
            assert_eq!(function(driver, server.microphone, ptr::dangling()), 0);
            assert_eq!(function(driver, server.feed, ptr::dangling()), 0);
            // A stream is not a device.
            assert_eq!(function(driver, 3, ptr::dangling()), error::BAD_DEVICE);
        }
    }
}
