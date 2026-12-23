//! Records the way most call apps and browsers do: through Apple's voice processing. That joins the
//! microphone and the loudspeakers to a device of its own, takes echoes out, and sets the level.

use crate::core_audio::{done, Result};
use objc2_audio_toolbox::{
    kAUVoiceIOProperty_BypassVoiceProcessing, kAudioOutputUnitProperty_CurrentDevice,
    kAudioOutputUnitProperty_SetInputCallback, kAudioUnitManufacturer_Apple,
    kAudioUnitProperty_SetRenderCallback, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Global,
    kAudioUnitScope_Input, kAudioUnitScope_Output, kAudioUnitSubType_VoiceProcessingIO,
    kAudioUnitType_Output, AURenderCallbackStruct, AudioComponentDescription,
    AudioComponentFindNext, AudioComponentInstanceDispose, AudioComponentInstanceNew,
    AudioOutputUnitStart, AudioOutputUnitStop, AudioUnit, AudioUnitInitialize, AudioUnitRender,
    AudioUnitRenderActionFlags, AudioUnitSetProperty, AudioUnitUninitialize,
};
use objc2_core_audio_types::{
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM, AudioBuffer,
    AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
};
use quell_feed::SAMPLE_RATE;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use std::{mem, thread};

/// The sides of the unit: what it plays, and what it records.
const LOUDSPEAKERS: u32 = 0;
const MICROPHONE: u32 = 1;

/// Room for the largest blocks that there are.
const FRAMES: usize = 4_096;

/// A call, as far as it needs a microphone.
struct Call {
    unit: AudioUnit,
    heard: Mutex<Heard>,
}

struct Heard {
    block: Box<[f32; FRAMES]>,
    samples: usize,
    energy: f64,
    last: Option<Instant>,
    /// The longest time from one block to the next.
    gap: Duration,
    status: i32,
}

impl Heard {
    fn new() -> Self {
        Self {
            block: Box::new([0.0; FRAMES]),
            samples: 0,
            energy: 0.0,
            last: None,
            gap: Duration::ZERO,
            status: 0,
        }
    }
}

/// Has a call with a microphone for some seconds, and says what came of it.
pub fn talk(microphone: u32, time: Duration, is_processed: bool) -> Result<String> {
    let call = Call::start(microphone, is_processed)?;
    thread::sleep(time);
    let heard = call.end()?;
    done("AudioUnitRender", heard.status)?;
    let level = (heard.energy / heard.samples.max(1) as f64).sqrt();
    let (seconds, gap) = (
        heard.samples as f64 / f64::from(SAMPLE_RATE),
        heard.gap.as_millis(),
    );
    Ok(format!(
        "{seconds:.2} s of sound in {time:.0?}, the level is {level:.4}, the longest wait {gap} ms"
    ))
}

impl Call {
    fn start(microphone: u32, is_processed: bool) -> Result<Box<Self>> {
        let description = AudioComponentDescription {
            componentType: kAudioUnitType_Output,
            componentSubType: kAudioUnitSubType_VoiceProcessingIO,
            componentManufacturer: kAudioUnitManufacturer_Apple,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        // SAFETY: the description is a valid one.
        let component =
            unsafe { AudioComponentFindNext(ptr::null_mut(), NonNull::from(&description)) };
        if component.is_null() {
            return Err("this Mac has no voice processing".into());
        }
        let mut call = Box::new(Self {
            unit: ptr::null_mut(),
            heard: Mutex::new(Heard::new()),
        });
        // SAFETY: the component was just found.
        done("AudioComponentInstanceNew", unsafe {
            AudioComponentInstanceNew(component, NonNull::from(&mut call.unit))
        })?;

        let format = AudioStreamBasicDescription {
            mSampleRate: SAMPLE_RATE.into(),
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 1,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let client = ptr::from_ref(&*call).cast_mut().cast();
        let hear = AURenderCallbackStruct {
            inputProc: Some(hear),
            inputProcRefCon: client,
        };
        let say_nothing = AURenderCallbackStruct {
            inputProc: Some(say_nothing),
            inputProcRefCon: client,
        };
        let (global, input) = (kAudioUnitScope_Global, kAudioUnitScope_Input);
        let output = kAudioUnitScope_Output;
        let device = kAudioOutputUnitProperty_CurrentDevice;
        call.set("the microphone", device, global, MICROPHONE, &microphone)?;
        let bypass = kAUVoiceIOProperty_BypassVoiceProcessing;
        let is_bypassed = u32::from(!is_processed);
        call.set("no processing", bypass, global, MICROPHONE, &is_bypassed)?;
        let property = kAudioUnitProperty_StreamFormat;
        call.set("the format", property, output, MICROPHONE, &format)?;
        call.set("the format", property, input, LOUDSPEAKERS, &format)?;
        let property = kAudioOutputUnitProperty_SetInputCallback;
        call.set("who hears", property, global, LOUDSPEAKERS, &hear)?;
        let property = kAudioUnitProperty_SetRenderCallback;
        call.set("who talks", property, input, LOUDSPEAKERS, &say_nothing)?;
        // SAFETY: the unit is a valid one, and the call stays where it is until it has ended.
        unsafe {
            done("AudioUnitInitialize", AudioUnitInitialize(call.unit))?;
            done("AudioOutputUnitStart", AudioOutputUnitStart(call.unit))?;
        }
        Ok(call)
    }

    fn set<T>(&self, what: &str, property: u32, scope: u32, side: u32, value: &T) -> Result<()> {
        let size = size_of::<T>() as u32;
        // SAFETY: the value is valid for its size.
        let status = unsafe {
            let value = ptr::from_ref(value).cast();
            AudioUnitSetProperty(self.unit, property, scope, side, value, size)
        };
        done("AudioUnitSetProperty", status).map_err(|error| format!("{what}: {error}"))
    }

    fn end(&self) -> Result<Heard> {
        // SAFETY: the unit is a valid one.
        done("AudioOutputUnitStop", unsafe {
            AudioOutputUnitStop(self.unit)
        })?;
        // For a callback that may still be running.
        thread::sleep(Duration::from_millis(100));
        let mut heard = self.heard.lock().map_err(|error| error.to_string())?;
        Ok(mem::replace(&mut *heard, Heard::new()))
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if !self.unit.is_null() {
            // SAFETY: the unit is a valid one, and nobody uses it any more.
            unsafe {
                AudioOutputUnitStop(self.unit);
                AudioUnitUninitialize(self.unit);
                AudioComponentInstanceDispose(self.unit);
            }
        }
    }
}

unsafe extern "C-unwind" fn hear(
    call: NonNull<c_void>,
    flags: NonNull<AudioUnitRenderActionFlags>,
    time: NonNull<AudioTimeStamp>,
    side: u32,
    frames: u32,
    _: *mut AudioBufferList,
) -> i32 {
    // SAFETY: Core Audio passes on what it was given, which lives until the unit has stopped.
    let call = unsafe { call.cast::<Call>().as_ref() };
    // Nobody else locks it before the end.
    let Ok(mut heard) = call.heard.try_lock() else {
        return 0;
    };
    let frames = frames as usize;
    if frames > FRAMES {
        heard.status = -1;
        return 0;
    }
    let mut list = AudioBufferList {
        mNumberBuffers: 1,
        mBuffers: [AudioBuffer {
            mNumberChannels: 1,
            mDataByteSize: (frames * size_of::<f32>()) as u32,
            mData: heard.block.as_mut_ptr().cast(),
        }],
    };
    // SAFETY: the list has room for so many frames.
    let status = unsafe {
        let list = NonNull::from(&mut list);
        AudioUnitRender(call.unit, flags.as_ptr(), time, side, frames as u32, list)
    };
    if status != 0 {
        heard.status = status;
        return 0;
    }
    let energy = heard.block[..frames]
        .iter()
        .map(|&sample| f64::from(sample).powi(2));
    let (energy, now) = (energy.sum::<f64>(), Instant::now());
    heard.energy += energy;
    heard.samples += frames;
    let gap = heard.last.map(|last| now - last).unwrap_or_default();
    heard.gap = heard.gap.max(gap);
    heard.last = Some(now);
    0
}

unsafe extern "C-unwind" fn say_nothing(
    _: NonNull<c_void>,
    _: NonNull<AudioUnitRenderActionFlags>,
    _: NonNull<AudioTimeStamp>,
    _: u32,
    _: u32,
    list: *mut AudioBufferList,
) -> i32 {
    // SAFETY: the list is null or valid, and has one buffer, as there is one channel.
    if let Some(list) = unsafe { list.as_mut() } {
        let buffer = &mut list.mBuffers[0];
        if !buffer.mData.is_null() {
            // SAFETY: the buffer has as many bytes as it says.
            unsafe {
                ptr::write_bytes(buffer.mData.cast::<u8>(), 0, buffer.mDataByteSize as usize)
            };
        }
    }
    0
}
