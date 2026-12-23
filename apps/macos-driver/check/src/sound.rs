//! Plays into the feed and compares it with what arrives at the microphone.

use crate::call::talk;
use crate::core_audio::{device, Io, Result};
use crate::signal::{sample, Run, Take};
use quell_feed::{Feed, FEED_UID, MICROPHONE_UID, SAMPLE_RATE};
use quell_microphone::{clock::PERIOD, DELAY};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, mem, thread};

/// The block sizes of two apps that record: one that talks, and one that takes its time. For so
/// many seconds they do.
const LISTENERS: [&str; 2] = ["480", "1024"];
const SECONDS: &str = "6";

/// Of so many samples in a hundred it is enough if they arrive. The virtual machines on which this
/// runs are busy, and sometimes do not call an app in time. Then there is silence. That a sample
/// comes at a wrong time, or is not what was played, is never right, but for what [`is_repeated`].
const ENOUGH: i64 = 90;

/// One of so many samples may come once more.
const RARE: i64 = 200;

/// So long after the beginning and before the end of the sound, 0.1 seconds, Core Audio may fade
/// it. Nobody says that it does, and nobody says that it does not.
const EDGE: i64 = 4_800;

/// An app gets most samples within this time, or people begin to talk at the same time.
const QUICK: Duration = Duration::from_millis(100);

pub fn check() -> Result<()> {
    let result = several_apps_record();
    if let Err(reason) = &result {
        println!("FAILED, but the rest may tell why: {reason}");
    }
    the_app_plays().and(result)
}

/// Plays samples that tell their sample time, while two other processes record them, and a third
/// one has a call.
fn several_apps_record() -> Result<()> {
    println!("Two apps record what is played into the feed, sample by sample:");
    let feed = Io::start(device(FEED_UID)?, 512, |cycle| {
        for (time, place) in (cycle.output_time..).zip(cycle.output) {
            *place = sample(time);
        }
    })?;
    thread::sleep(Duration::from_millis(500));
    // What the app goes by when it decides whether to open the real microphone.
    let is_in_use_before = quell_feed::is_in_use();
    let listeners = [
        start_app(&["listen", LISTENERS[0], SECONDS])?,
        start_app(&["listen", LISTENERS[1], SECONDS])?,
    ];
    thread::sleep(Duration::from_secs(1));
    // Comes and goes twice while the others record.
    let caller = start_app(&["call"])?;
    thread::sleep(Duration::from_secs(1));
    let is_in_use_meanwhile = quell_feed::is_in_use();
    let mut all_passed = true;
    for listener in listeners {
        all_passed &= has_passed(listener)?;
    }
    if !has_passed(caller)? {
        // That a Mac without loudspeakers has no voice processing says nothing about ours.
        println!("::warning title=Call app::the microphone was not tried with voice processing");
    }
    let end = Instant::now();
    while quell_feed::is_in_use() && end.elapsed() < Duration::from_secs(5) {
        thread::sleep(Duration::from_millis(10));
    }
    println!(
        "in use before, meanwhile, and {:.0?} later: {is_in_use_before}, {is_in_use_meanwhile}, {}",
        end.elapsed(),
        quell_feed::is_in_use()
    );
    drop(feed);
    if !all_passed {
        return Err("an app did not get what was played".into());
    }
    if is_in_use_before || !is_in_use_meanwhile || quell_feed::is_in_use() {
        return Err("Core Audio does not know whether somebody records".into());
    }
    Ok(())
}

fn start_app(arguments: &[&str]) -> Result<Child> {
    let program = env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new(program);
    let child = command.args(arguments).stdout(Stdio::piped()).spawn();
    child.map_err(|error| error.to_string())
}

/// Waits for the end of an app, and shows what it had to say.
fn has_passed(app: Child) -> Result<bool> {
    let output = app.wait_with_output().map_err(|error| error.to_string())?;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        println!("  | {line}");
    }
    Ok(output.status.success())
}

/// An app that has two calls, once with everything that Apple does to a voice and once without.
/// What is played is no voice, so the level says little unless it is left alone.
pub fn call() -> Result<()> {
    let microphone = device(MICROPHONE_UID)?;
    for (what, is_processed) in [("with", true), ("without", false)] {
        let heard = talk(microphone, Duration::from_millis(1_500), is_processed)?;
        println!("a call app, {what} voice processing: {heard}");
    }
    Ok(())
}

/// An app that records what [`several_apps_record`] plays.
pub fn listen(frames: &str, seconds: &str) -> Result<()> {
    let (Ok(frames), Ok(seconds)) = (frames.parse(), seconds.parse()) else {
        return Err("the arguments are to be numbers".into());
    };
    let take = record(frames, || {
        thread::sleep(Duration::from_secs(seconds));
        Ok(())
    })?;
    let runs = without_fades(&take.runs());
    let recorded = take.samples.len() as i64;
    let longest = runs.iter().max_by_key(|run| run.length);
    let delay = longest.map_or(i64::from(DELAY), Run::delay);
    let (right, others): (Vec<&Run>, Vec<&Run>) = runs.iter().partition(|run| run.delay() == delay);
    let (repeated, wrong): (Vec<&Run>, Vec<&Run>) =
        others.into_iter().partition(|run| is_repeated(run, delay));
    let [right, repeated, wrong] = [right, repeated, wrong].map(|runs| samples(&runs));
    println!(
        "blocks of {frames}: of {recorded} samples, {right} came with a delay of {delay}, \
         {repeated} were repeated, {wrong} came with another delay, and {} were silent",
        recorded - right - repeated - wrong,
    );
    if delay != i64::from(DELAY) {
        // Then the numbers of the driver are not those that apps see. How long it really takes,
        // is measured below.
        println!("the driver has a delay of {DELAY}, so apps count samples in another way");
    }
    println!("the app was called too late {} times", take.skips());
    explain(&take);
    if recorded < (seconds * u64::from(SAMPLE_RATE)) as i64 * ENOUGH / 100 {
        return Err(
            "too few samples came: the microphone is too slow, or this Mac too busy".into(),
        );
    }
    if wrong > 0 || repeated > recorded / RARE {
        return Err("there was sound that was not played at this time".into());
    }
    if right < recorded * ENOUGH / 100 {
        return Err(TOO_LITTLE.into());
    }
    Ok(())
}

/// Plays as the app does, and records before, during and after that.
fn the_app_plays() -> Result<()> {
    println!("The app plays for three seconds:");
    // Until the last of what was played before has been heard.
    thread::sleep(Duration::from_millis(500));
    // The number of the first sample of each block, and when Core Audio has asked for it.
    let played = Arc::new(Mutex::new(Vec::<(i64, Instant)>::with_capacity(10_000)));
    let (blocks, mut next) = (played.clone(), 0);
    let take = record(512, || {
        thread::sleep(Duration::from_secs(1));
        let feed = Feed::open(move |samples| {
            if let Ok(mut blocks) = blocks.try_lock() {
                blocks.push((next, Instant::now()));
            }
            for place in samples {
                *place = sample(next);
                next += 1;
            }
        });
        let feed = feed.map_err(|error| error.to_string())?;
        thread::sleep(Duration::from_secs(3));
        let is_running = feed.is_running();
        drop(feed);
        thread::sleep(Duration::from_millis(1_500));
        if is_running {
            Ok(())
        } else {
            Err("Core Audio did not ask the feed for sound".into())
        }
    })?;

    let played = mem::take(&mut *played.lock().map_err(|error| error.to_string())?);
    let Some(&(last, _)) = played.last() else {
        return Err("Core Audio has never asked the feed for sound".into());
    };
    let runs = without_fades(&take.runs());
    let arrived = samples(&runs.iter().collect::<Vec<_>>());
    println!("{last} samples or a block more were played, {arrived} have arrived");
    explain(&take);
    let (Some(first_run), Some(last_run), Some(end)) =
        (runs.first(), runs.last(), take.blocks.last())
    else {
        return Err(TOO_LITTLE.into());
    };
    let second = i64::from(SAMPLE_RATE);
    let silence = [
        first_run.start - take.blocks[0].start,
        end.end() - last_run.end(),
    ];
    println!(
        "silence of {} samples before and {} after",
        silence[0], silence[1]
    );
    let latency = latency(&played, &take, &runs);

    // The numbers are those of this feed only if nothing older was heard.
    let is_known = |run: &Run| run.number + run.length <= last + second;
    if !runs.iter().all(is_known) {
        return Err("there was sound that this feed has not played".into());
    }
    if arrived < last * ENOUGH / 100 {
        return Err(TOO_LITTLE.into());
    }
    if silence[0] < second / 2 || silence[1] < second {
        return Err("it was not silent before or after the feed".into());
    }
    if latency.is_none_or(|latency| latency > QUICK) {
        return Err("it takes too long".into());
    }
    Ok(())
}

/// How long it takes, for most samples, from the moment at which Core Audio asks for one to the
/// moment at which another app gets it.
fn latency(played: &[(i64, Instant)], take: &Take, runs: &[Run]) -> Option<Duration> {
    let latency = |&(number, asked): &(i64, Instant)| {
        let time = runs.iter().find_map(|run| run.time_of(number))?;
        take.arrival(time)?.checked_duration_since(asked)
    };
    let mut times: Vec<Duration> = played.iter().filter_map(latency).collect();
    times.sort();
    let (first, last) = (times.first()?, times.last()?);
    let middle = times[times.len() / 2];
    println!("from the feed to the app it takes {first:.1?} to {last:.1?}, mostly {middle:.1?}");
    Some(middle)
}

const TOO_LITTLE: &str = "too little of the sound has arrived. If there was nothing but silence, \
    and other apps can record from the microphone, then macOS does not allow it to this program \
    (System Settings > Privacy & Security > Microphone)";

/// Whether this is sound that was played a whole number of periods before.
///
/// Core Audio puts what an app plays into a buffer of its own, one period long, and hands it to the
/// driver from there. If the app is late, the buffer still holds the sound of the last round. The
/// driver leaves that out, but one kind escapes it: a block that came too late to be heard when it
/// was due, in a place where the app is late again in the next round.
fn is_repeated(run: &Run, delay: i64) -> bool {
    (run.delay() - delay) % i64::from(PERIOD) == 0
}

fn samples(runs: &[&Run]) -> i64 {
    runs.iter().map(|run| run.length).sum()
}

/// Leaves out the samples around the beginning and the end that Core Audio has faded. Their numbers
/// do not follow each other, as they do in whatever was played.
fn without_fades(runs: &[Run]) -> Vec<Run> {
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
        return Vec::new();
    };
    let inner = first.start + EDGE..last.end() - EDGE;
    let is_faded = |run: &&Run| run.length < 16 && !inner.contains(&run.start);
    runs.iter().filter(|run| !is_faded(run)).copied().collect()
}

/// Shows what was recorded, for people who have to find out what is wrong with it.
fn explain(take: &Take) {
    let runs = take.runs();
    println!("{} pieces of sound:", runs.len());
    for run in runs.iter().take(10) {
        println!("  {run}");
    }
    // The numbers are spread evenly from -1 to 1.
    println!("the level is {:.3}, and was 0.577", take.level());
}

/// Records from the microphone in blocks of `frames`, as long as `meanwhile` takes.
fn record(frames: u32, meanwhile: impl FnOnce() -> Result<()>) -> Result<Take> {
    let take = Arc::new(Mutex::new(Take::with_room_for(10 * SAMPLE_RATE as usize)));
    let recorded = take.clone();
    let microphone = Io::start(device(MICROPHONE_UID)?, frames, move |cycle| {
        // Nobody else locks it before the end.
        if let Ok(mut take) = recorded.try_lock() {
            take.add(cycle.input_time, cycle.input);
        }
    })?;
    meanwhile()?;
    drop(microphone);
    let take = mem::take(&mut *take.lock().map_err(|error| error.to_string())?);
    Ok(take)
}
