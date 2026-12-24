//! Makes the Quell microphone the one that programs record from if nobody has told them which, and
//! gives that place back to the microphone of the person.
//!
//! Which one that was is written to a file before anything is changed. The system keeps ours in its
//! place when Quell has crashed or the power has failed, and the next start would not know of any
//! other.
//!
//! Somebody else may make another one the default meanwhile: the person, or the system when a
//! headset is plugged in. Quell takes that for the microphone of the person from then on, and the
//! place back, but only once. Whoever insists gets it.
//!
//! The microphone of the person may be away for a while. The one that is used instead is not taken
//! for a choice, and the right one gets its place back as soon as it is there.

use crate::scout::settle;
use crate::sound::Sound;
use crate::state::Device;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Seconds that the system may take to do what it was told.
const PATIENCE: f64 = 3.0;
/// Seconds after which another default is a new event, and nobody who insists.
const INSISTENCE: f64 = 10.0;
/// The longest pause in seconds after the system has refused.
const PAUSE: f64 = 60.0;

/// The devices that programs use if nobody has told them which: one for calls, and one for all
/// else. Only Windows tells them apart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    pub general: Option<String>,
    pub calls: Option<String>,
}

impl Defaults {
    pub fn both(id: &str) -> Self {
        Self {
            general: Some(id.into()),
            calls: Some(id.into()),
        }
    }
}

/// What the sound system says about who has chosen the default microphone.
#[derive(Clone, Debug, PartialEq, Eq)]
// Only the servers of Linux say anything.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum Chosen {
    /// It does not say.
    Unknown,
    /// Nobody. The system takes the best one that is there.
    Nobody,
    /// Somebody has chosen this one, which may be away.
    Input(String),
}

/// The microphones that are the default whenever Quell does not run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Usual {
    #[serde(flatten)]
    chosen: Defaults,
    /// Whether nobody has chosen any, so that the best one that is there is the right one.
    nobody: bool,
    /// What Quell has made the default instead, since the right one was away. As long as this is
    /// here, ours is not the default.
    instead: Option<Defaults>,
}

impl Usual {
    fn both(id: &str) -> Self {
        Defaults::both(id).into()
    }
}

impl From<Defaults> for Usual {
    fn from(chosen: Defaults) -> Self {
        Self {
            chosen,
            ..Default::default()
        }
    }
}

/// How things stand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// The Quell microphone is the default.
    pub active: bool,
    /// Somebody insists on another one.
    pub given_in: bool,
}

pub struct Everywhere {
    sound: Arc<dyn Sound>,
    file: PathBuf,
    /// Whether the Quell microphone shall be the default as soon as that makes sense.
    wanted: AtomicBool,
    given_in: AtomicBool,
    /// Whoever changes the default holds the lock.
    memory: Mutex<Memory>,
}

#[derive(Default)]
struct Memory {
    /// Whether anybody has looked yet.
    begun: bool,
    /// The microphone that Quell itself uses if the person has chosen none.
    own: Option<String>,
    /// What was the default before, until that is so again. The file says the same.
    before: Option<Usual>,
    /// What was given its place back last.
    restored: Option<Usual>,
    /// The id of ours, and all other inputs, as seen last.
    ours: Option<String>,
    inputs: Vec<Device>,
    /// When those were seen first that were not there from the beginning.
    arrivals: Vec<(String, f64)>,
    /// Since when ours should be the default, and whether it has really been.
    since: Option<f64>,
    held: bool,
    /// What was found in its place at the last look.
    found: Option<Defaults>,
    /// When it had to be made the default once more.
    again: Option<f64>,
    /// How often in a row the system has refused, and when to try again.
    refused: i32,
    due: f64,
}

impl Everywhere {
    pub fn new(sound: Arc<dyn Sound>, file: PathBuf, wanted: bool) -> Self {
        let before = read(&file);
        let own = before
            .clone()
            .and_then(|before| before.chosen.calls.or(before.chosen.general));
        let memory = Memory {
            before,
            own,
            ..Default::default()
        };
        Self {
            sound,
            file,
            wanted: AtomicBool::new(wanted),
            given_in: AtomicBool::new(false),
            memory: Mutex::new(memory),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Say whether ours shall be the default. Does not wait for anything: it happens at the next
    /// look, which is due if this returns true.
    pub fn want(&self, wanted: bool) -> bool {
        let is_new = self.wanted.swap(wanted, SeqCst) != wanted;
        if is_new && wanted {
            self.given_in.store(false, SeqCst);
        }
        is_new
    }

    /// Whether it is worth looking again in a moment.
    pub fn is_expecting(&self) -> bool {
        let memory = self.lock();
        memory.found.is_some() || (memory.since.is_some() && !memory.held)
    }

    /// Nobody can say which devices there are. What is the default afterwards is nobody's choice.
    pub fn lose_sight(&self) {
        self.lock().let_go();
    }

    /// See to it that the right microphone is the default, and mark the one among `inputs` that
    /// Quell itself takes for it. `ours` is the id of the Quell microphone if that is ready, and
    /// `was_there` whether the system had it already when somebody looked for devices.
    pub fn look(
        &self,
        ours: Option<&str>,
        was_there: bool,
        inputs: &mut [Device],
        now: f64,
    ) -> Outcome {
        let mut memory = self.lock();
        let memory = &mut *memory;
        // What the system says at the first look, with ours at hand, was chosen while Quell was away.
        let is_first = !std::mem::replace(&mut memory.begun, true);
        let is_choice = is_first && was_there;
        let is_gone = ours.is_none() && memory.since.is_some();
        if !was_there {
            memory.let_go();
        }
        if let Some(ours) = ours {
            memory.ours = Some(ours.into());
        }
        memory.meet(inputs, (!is_first).then_some(now));
        self.see_choice(memory);
        memory.mark(&*self.sound, inputs);
        let wanted = self.wanted.load(SeqCst) && !self.given_in.load(SeqCst);
        let active = match ours {
            Some(ours) if wanted && !inputs.is_empty() => self.hold(memory, ours, is_choice, now),
            _ => {
                memory.let_go();
                (memory.again, memory.refused, memory.due) = (None, 0, 0.0);
                if is_choice && memory.before.is_some() && !memory.is_owing() {
                    if let Ok(current) = self.sound.default_inputs() {
                        if ours.map(Defaults::both).as_ref() != Some(&current) {
                            memory.learn(&current, self.sound.chosen_input(&current));
                        }
                    }
                }
                self.give_back(memory, is_gone, false);
                false
            }
        };
        inputs.iter_mut().for_each(|device| device.default = false);
        memory.mark(&*self.sound, inputs);
        Outcome {
            active,
            given_in: self.given_in.load(SeqCst),
        }
    }

    /// Have ours be the default, and return whether it is. If the default is another one although
    /// Quell has changed nothing yet, `is_choice` says whether that is what the person wants.
    fn hold(&self, memory: &mut Memory, ours: &str, is_choice: bool, now: f64) -> bool {
        let Ok(current) = self.sound.default_inputs() else {
            return false;
        };
        if current == Defaults::both(ours) {
            memory.held = true;
            memory.found = None;
            memory.since = memory.since.or(Some(now));
            if memory.before.is_none() {
                // Somebody has picked ours by hand. When Quell ends, it is of no use to anybody.
                memory.learn(&current, self.sound.chosen_input(&current));
                let _ = self.remember(memory);
            } else if memory.owed().is_some() {
                let _ = self.remember(memory);
            }
            return true;
        }
        if memory.held && memory.found.as_ref() != Some(&current) {
            // Windows turns to a headset for one role after the other. That is one event, not two.
            memory.found = Some(current);
            return false;
        }
        let since = memory.since.filter(|_| !memory.held);
        if since.is_some_and(|since| now - since < PATIENCE) {
            return false;
        }
        let was_taken = memory.since.is_some();
        memory.let_go();
        if was_taken {
            // The system may not have written down yet what has just been chosen.
            memory.learn(&current, Chosen::Unknown);
        } else if memory.before.is_none() || (is_choice && !memory.is_owing()) {
            memory.learn(&current, self.sound.chosen_input(&current));
        }
        if was_taken {
            let insists = |again| now - again < INSISTENCE && !memory.are_new(&current, again);
            if memory.again.is_some_and(insists) {
                self.given_in.store(true, SeqCst);
                memory.again = None;
                self.give_back(memory, false, false);
                return false;
            }
            memory.again = Some(now);
        }
        if now < memory.due {
            return false;
        }
        let ours = Defaults::both(ours);
        let owed = memory.owed();
        let done = self.remember(memory).is_ok() && self.sound.set_defaults(&ours).is_ok();
        if !done {
            memory.refused += 1;
            memory.due = now + 2f64.powi(memory.refused).min(PAUSE);
            if let Some(before) = memory.before.as_mut().filter(|_| owed.is_some()) {
                before.instead = owed;
                let _ = self.remember(memory);
            }
            // It may be the default for some programs and not for others.
            self.give_back(memory, false, false);
            return false;
        }
        memory.refused = 0;
        memory.since = Some(now);
        memory.held = self.sound.default_inputs().is_ok_and(|now| now == ours);
        memory.held
    }

    /// If somebody has chosen another microphone than the one that Quell has made the default
    /// instead of the usual one, that is none of our business any more.
    fn see_choice(&self, memory: &mut Memory) {
        let Some(instead) = memory.before.as_ref().and_then(|b| b.instead.clone()) else {
            return;
        };
        let Ok(current) = self.sound.default_inputs() else {
            return;
        };
        let is_other = |now: &Option<String>, instead: &Option<String>| {
            memory.there(instead).is_some() && now != instead && *now != memory.ours
        };
        if is_other(&current.general, &instead.general) || is_other(&current.calls, &instead.calls)
        {
            self.forget(memory);
        }
    }

    /// Make the microphones of the person the default again wherever ours is it, and also where the
    /// system has made its own choice because ours `is_gone`. For one that is away another one has
    /// to do until it is there again, unless Quell `ends` and the system can wait for it. What
    /// cannot be done now is done at the next look, or after the next start.
    fn give_back(&self, memory: &mut Memory, is_gone: bool, ends: bool) {
        let Some(before) = memory.before.clone() else {
            return;
        };
        let Ok(current) = self.sound.default_inputs() else {
            return;
        };
        let is_ours = |id: &Option<String>| id.is_some() && *id == memory.ours;
        let instead = before.instead.clone().unwrap_or_default();
        let is_away = before.nobody || memory.there(&before.chosen.general).is_none();
        if ends && is_away && (is_ours(&current.general) || instead.general.is_some()) {
            let chosen = before.chosen.general.as_deref().filter(|_| !before.nobody);
            if let Ok(true) = self.sound.choose_input(chosen) {
                return self.forget(memory);
            }
        }
        // What is to be the default for a role, and whether that is only for now.
        let back = |now: &Option<String>, chosen: &Option<String>, instead: Option<String>| {
            let right = memory.there(chosen);
            let is_right = right.is_some();
            let id = if is_ours(now) || instead.is_some() {
                // With one that is away everybody would record nothing.
                right
                    .or_else(|| memory.there(&memory.own))
                    .or_else(|| default(&memory.inputs))
            } else if is_gone {
                right.or_else(|| now.clone())
            } else {
                None
            };
            (id, is_right)
        };
        let general = back(&current.general, &before.chosen.general, instead.general);
        let calls = back(&current.calls, &before.chosen.calls, instead.calls);
        let stays = |now, back: &Option<String>| is_ours(now) && back.is_none();
        if stays(&current.general, &general.0) || stays(&current.calls, &calls.0) {
            return;
        }
        let new = |(id, _): &(Option<String>, bool), now| id.clone().filter(|id| Some(id) != now);
        let change = Defaults {
            general: new(&general, current.general.as_ref()),
            calls: new(&calls, current.calls.as_ref()),
        };
        if change != Defaults::default() && self.sound.set_defaults(&change).is_err() {
            return;
        }
        let for_now = |(id, is_right): (Option<String>, bool)| id.filter(|_| !is_right);
        let instead = Defaults {
            general: for_now(general),
            calls: for_now(calls),
        };
        if instead == Defaults::default() {
            return self.forget(memory);
        }
        if let Some(before) = &mut memory.before {
            before.instead = Some(instead);
        }
        let _ = self.remember(memory);
    }

    /// All is as it was before ours was the default.
    fn forget(&self, memory: &mut Memory) {
        memory.restored = memory.before.take();
        let _ = fs::remove_file(&self.file);
    }

    /// Give the place back now, since Quell or its microphone is about to go, and do not take it
    /// before somebody says so.
    pub fn release(&self) {
        self.wanted.store(false, SeqCst);
        let mut memory = self.lock();
        memory.let_go();
        if let Ok(there) = self.sound.scan() {
            // Since the last look the usual one may have been unplugged.
            let is_there = |input: &Device| there.inputs.iter().any(|device| device.id == input.id);
            memory.inputs.retain(is_there);
        }
        self.see_choice(&mut memory);
        self.give_back(&mut memory, false, true);
    }

    /// Write down what was the default, so that it outlives even a power cut.
    fn remember(&self, memory: &Memory) -> io::Result<()> {
        if memory.before == read(&self.file) {
            return Ok(());
        }
        if let Some(folder) = self.file.parent() {
            fs::create_dir_all(folder)?;
        }
        let beside = self.file.with_extension("new");
        let mut file = File::create(&beside)?;
        file.write_all(&serde_json::to_vec(&memory.before)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&beside, &self.file)
    }
}

impl Memory {
    /// From now on another default is nothing that somebody has taken from ours.
    fn let_go(&mut self) {
        (self.since, self.held, self.found) = (None, false, None);
    }

    /// Whether the default is one that Quell has chosen because the right one was away.
    fn is_owing(&self) -> bool {
        let before = self.before.as_ref();
        before.is_some_and(|before| before.instead.is_some())
    }

    /// Ours is the default from now on, and no longer what was it instead of the right one.
    fn owed(&mut self) -> Option<Defaults> {
        self.before.as_mut()?.instead.take()
    }

    /// The input with this id, if it is there.
    fn there(&self, id: &Option<String>) -> Option<String> {
        let mut inputs = self.inputs.iter();
        id.clone()
            .filter(|id| inputs.any(|device| device.id == *id))
    }

    /// Take note of who is there, and of who has come at the time `now` if this is not the first
    /// look.
    fn meet(&mut self, inputs: &[Device], now: Option<f64>) {
        let is_there = |id: &str| inputs.iter().any(|device| device.id == id);
        self.arrivals.retain(|(id, _)| is_there(id));
        for device in inputs {
            if let Some(now) = now.filter(|_| self.there(&Some(device.id.clone())).is_none()) {
                self.arrivals.push((device.id.clone(), now));
            }
        }
        self.inputs = inputs.to_vec();
    }

    /// Whether everything that is the default instead of ours was not there at the time `then`.
    fn are_new(&self, current: &Defaults, then: f64) -> bool {
        let others = [&current.general, &current.calls].into_iter();
        others.filter(|id| **id != self.ours).all(|id| {
            let mut arrivals = self.arrivals.iter();
            arrivals.any(|(new, came)| Some(new) == id.as_ref() && *came > then)
        })
    }

    /// Mark the microphone that Quell uses if the person has chosen none in Quell.
    fn mark(&mut self, sound: &dyn Sound, inputs: &mut [Device]) {
        if let Some(Usual { chosen, .. }) = &self.before {
            // What the system says is of our own making. Quell is there for calls, so if there are
            // two, it listens to the one for these.
            let there = self
                .there(&chosen.calls)
                .or_else(|| self.there(&chosen.general))
                .or_else(|| sound.best_input(self.there(&self.own).as_deref()));
            for device in inputs.iter_mut() {
                device.default = Some(&device.id) == there.as_ref();
            }
        }
        settle(inputs, &mut self.own);
        self.inputs = inputs.to_vec();
    }

    /// The person or the system has made these the default. `chosen` is what the system says about
    /// who it was.
    fn learn(&mut self, current: &Defaults, chosen: Chosen) {
        let (general, calls) = (self.there(&current.general), self.there(&current.calls));
        self.own = calls.clone().or(general.clone()).or(self.own.take());
        let before = self.before.take().unwrap_or_default().chosen;
        let restored = self.restored.take();
        let is_restored = |usual: &Usual| usual.chosen == *current;
        if let Some(usual) = restored.filter(is_restored) {
            // The system may not have written down yet that it was a choice.
            self.before = Some(Usual::from(usual.chosen));
            return;
        }
        self.before = match chosen {
            Chosen::Input(id) if Some(&id) != self.ours.as_ref() => Some(Usual::both(&id)),
            // That ours was chosen, perhaps before a crash, is of no use when Quell ends.
            Chosen::Nobody | Chosen::Input(_) => Some(Usual {
                nobody: true,
                ..Default::default()
            }),
            Chosen::Unknown => {
                self.own = self.own.take().or_else(|| default(&self.inputs));
                let chosen = Defaults {
                    general: general.or(before.general).or(self.own.clone()),
                    calls: calls.or(before.calls).or(self.own.clone()),
                };
                Some(chosen.into())
            }
        };
    }
}

/// The id of the device that stands for the default.
pub fn default(devices: &[Device]) -> Option<String> {
    let device = devices.iter().find(|device| device.default);
    device.map(|device| device.id.clone())
}

fn read(file: &Path) -> Option<Usual> {
    let text = fs::read(file).ok()?;
    serde_json::from_slice(&text).ok()?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::fake::{Computer, OURS};
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    const OUR: &str = OURS[1];

    /// A computer with three microphones, ours among them, and one of these after the other.
    struct Bench {
        computer: Computer,
        everywhere: Everywhere,
        folder: PathBuf,
    }

    impl Bench {
        fn new() -> Self {
            static NUMBER: AtomicU32 = AtomicU32::new(0);
            let number = NUMBER.fetch_add(1, Relaxed);
            let name = format!("quell-test-usual-{}-{number}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            let computer = Computer::default();
            let sound = Arc::new(computer.clone());
            let everywhere = Everywhere::new(sound, folder.join("deep/usual.json"), true);
            Self {
                computer,
                everywhere,
                folder,
            }
        }

        /// As after a crash: only the file and the system remember anything.
        fn start_again(&mut self, wanted: bool) {
            let sound = Arc::new(self.computer.clone());
            self.everywhere = Everywhere::new(sound, self.everywhere.file.clone(), wanted);
        }

        /// Whether ours is the default at `now`, and the microphone that Quell uses. If another
        /// one is found there, the answer is that of the next look.
        fn look(&self, now: f64) -> (bool, Option<String>) {
            let answer = self.look_once(now);
            if self.everywhere.lock().found.is_none() {
                return answer;
            }
            assert!(!answer.0 && self.everywhere.is_expecting());
            self.look_once(now + 0.2)
        }

        fn look_once(&self, now: f64) -> (bool, Option<String>) {
            let mut inputs = self.computer.room().devices.inputs.clone();
            let was_there = inputs.iter().any(|device| device.id == OUR);
            inputs.retain(|device| device.id != OUR);
            let ours = was_there.then_some(OUR);
            let outcome = self.everywhere.look(ours, was_there, &mut inputs, now);
            assert!(!(outcome.active && outcome.given_in));
            (outcome.active, default(&inputs))
        }

        /// The same with a microphone that has to be there.
        fn uses(&self, now: f64) -> (bool, String) {
            let (active, own) = self.look(now);
            (active, own.unwrap())
        }

        fn defaults(&self) -> [String; 2] {
            let [Defaults { general, calls }, _] = self.computer.room().defaults();
            [general, calls].map(Option::unwrap)
        }

        fn has_given_in(&self) -> bool {
            self.everywhere.given_in.load(Relaxed)
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    fn is(active: bool, own: &str) -> (bool, String) {
        (active, own.into())
    }

    #[test]
    fn ours_is_the_default_until_nobody_wants_that_any_more() {
        let bench = Bench::new();
        assert_eq!(bench.uses(0.0), is(true, "mic"));
        assert_eq!(bench.defaults(), [OUR, OUR]);
        assert_eq!(read(&bench.everywhere.file), Some(Usual::both("mic")));
        assert_eq!(bench.uses(2.0), is(true, "mic"), "never itself");
        assert!(!bench.everywhere.is_expecting());
        assert_eq!(bench.computer.room().changes, 1);

        assert!(bench.everywhere.want(false) && !bench.everywhere.want(false));
        assert_eq!(bench.uses(4.0), is(false, "mic"));
        assert_eq!(bench.defaults(), ["mic", "mic"]);
        assert!(!bench.everywhere.file.exists());
        // From now on it is none of our business.
        bench.computer.room().set_default_input("usb");
        assert_eq!(bench.uses(6.0), is(false, "usb"));
        bench.computer.room().set_default_input(OUR);
        assert_eq!(bench.uses(8.0), is(false, "usb"));
        bench.everywhere.release();
        assert_eq!(bench.defaults(), [OUR, OUR], "somebody has picked it");
        assert_eq!(bench.computer.room().changes, 2);
    }

    #[test]
    fn the_one_for_calls_is_remembered_for_itself() {
        let bench = Bench::new();
        bench.computer.room().for_calls[0] = Some("usb".into());
        assert_eq!(bench.uses(0.0), is(true, "usb"), "it is used for calls");
        assert_eq!(bench.defaults(), [OUR, OUR]);
        bench.everywhere.release();
        assert_eq!(bench.defaults(), ["mic", "usb"]);

        // Somebody changes only one of them.
        bench.everywhere.want(true);
        assert_eq!(bench.uses(2.0), is(true, "usb"));
        bench.computer.room().for_calls[0] = Some("mic".into());
        assert_eq!(bench.uses(4.0), is(true, "mic"));
        assert_eq!(bench.defaults(), [OUR, OUR]);
        bench.everywhere.release();
        assert_eq!(bench.defaults(), ["mic", "mic"]);
    }

    #[test]
    fn a_new_microphone_is_taken_up_and_whoever_insists_gets_it() {
        let bench = Bench::new();
        bench.look(0.0);
        // A headset is plugged in, an hour later another one, and an hour later somebody insists.
        for (now, headset) in [(100.0, "usb"), (3700.0, "mic"), (7300.0, "usb")] {
            bench.computer.room().set_default_input(headset);
            assert_eq!(bench.uses(now), is(true, headset));
            assert_eq!(bench.defaults(), [OUR, OUR]);
            assert_eq!(read(&bench.everywhere.file), Some(Usual::both(headset)));
        }
        bench.computer.room().set_default_input("mic");
        assert_eq!(bench.uses(7306.0), is(false, "mic"));
        assert!(bench.has_given_in());
        assert_eq!(bench.defaults(), ["mic", "mic"]);
        assert!(!bench.everywhere.file.exists());
        let changes = bench.computer.room().changes;
        assert_eq!(bench.uses(8000.0), is(false, "mic"));
        assert_eq!(bench.computer.room().changes, changes);

        // The person switches it on again.
        bench.everywhere.want(false);
        bench.everywhere.want(true);
        assert_eq!(bench.uses(8002.0), is(true, "mic"));
        assert!(!bench.has_given_in());
    }

    #[test]
    fn who_gets_only_one_of_both_leaves_the_other_to_the_person() {
        let bench = Bench::new();
        bench.look(0.0);
        for now in [10.0, 12.0] {
            bench.computer.room().for_calls[0] = Some("usb".into());
            bench.look(now);
        }
        assert!(bench.has_given_in());
        assert_eq!(bench.defaults(), ["mic", "usb"]);
    }

    #[test]
    fn a_headset_that_windows_turns_to_step_by_step_is_one_event() {
        let bench = Bench::new();
        bench.look(0.0);
        for (general, calls) in [("usb", OUR), ("usb", "usb")] {
            bench.computer.room().set_default_input(general);
            bench.computer.room().for_calls[0] = Some(calls.into());
            assert!(!bench.look_once(2.0).0);
        }
        assert_eq!(bench.uses(2.2), is(true, "usb"));
        assert!(!bench.has_given_in());
        assert_eq!(bench.defaults(), [OUR, OUR]);
    }

    #[test]
    fn a_program_that_fights_wins_at_once() {
        let bench = Bench::new();
        bench.computer.room().insists = Some("usb".into());
        assert_eq!(bench.uses(0.0), is(false, "mic"));
        assert!(
            bench.everywhere.is_expecting(),
            "the system may need a while"
        );
        for step in 1..200 {
            bench.look(0.2 * step as f64);
        }
        assert!(bench.has_given_in() && !bench.everywhere.is_expecting());
        assert_eq!(bench.computer.room().changes, 2);
        assert_eq!(bench.uses(50.0), is(false, "usb"));
        assert_eq!(bench.defaults(), ["usb", "usb"]);
    }

    #[test]
    fn a_system_that_refuses_is_not_pestered() {
        let bench = Bench::new();
        bench.computer.room().fixed = true;
        for step in 0..300 {
            assert_eq!(bench.uses(2.0 * step as f64), is(false, "mic"));
        }
        assert!(!bench.has_given_in());
        assert!(!bench.everywhere.file.exists());
        assert!(bench.computer.room().changes < 20);
        bench.computer.room().fixed = false;
        assert_eq!(bench.uses(700.0), is(true, "mic"));
    }

    #[test]
    fn nothing_is_changed_that_could_not_be_put_back_after_a_crash() {
        let bench = Bench::new();
        // A file where the folder should be.
        fs::write(&bench.folder, "").unwrap();
        assert_eq!(bench.uses(0.0), is(false, "mic"));
        assert_eq!(bench.computer.room().changes, 0);
        fs::remove_file(&bench.folder).unwrap();
        assert_eq!(bench.uses(9.0), is(true, "mic"));
    }

    #[test]
    fn after_a_crash_the_usual_one_is_known() {
        let mut bench = Bench::new();
        bench.computer.room().set_default_input("usb");
        bench.look(0.0);
        bench.start_again(true);
        assert_eq!(bench.uses(0.0), is(true, "usb"));
        bench.start_again(false);
        assert_eq!(bench.uses(0.0), is(false, "usb"));
        assert_eq!(bench.defaults(), ["usb", "usb"]);

        // Somebody has helped himself meanwhile.
        bench.start_again(true);
        bench.look(0.0);
        bench.computer.room().set_default_input("mic");
        bench.start_again(true);
        assert_eq!(bench.uses(0.0), is(true, "mic"));
        bench.computer.room().set_default_input("usb");
        bench.start_again(false);
        assert_eq!(bench.uses(0.0), is(false, "usb"));
        assert_eq!(bench.defaults(), ["usb", "usb"]);
        assert!(!bench.everywhere.file.exists());
    }

    #[test]
    fn the_choice_of_a_system_that_has_just_started_is_not_the_persons() {
        let mut bench = Bench::new();
        bench.computer.room().set_default_input("usb");
        bench.look(0.0);
        // The power fails. On Linux ours is gone then, and is made after the first look.
        bench.start_again(true);
        let ours = bench.computer.room().unplug(OUR);
        bench.computer.room().set_default_input("mic");
        let mut inputs = bench.computer.room().devices.inputs.clone();
        bench.computer.room().devices.inputs.push(ours);
        let outcome = bench.everywhere.look(Some(OUR), false, &mut inputs, 0.0);
        assert!(outcome.active);
        assert_eq!(default(&inputs).as_deref(), Some("usb"));

        // The sound system is started again while Quell runs, and turns to the wrong one.
        bench.everywhere.lose_sight();
        bench.computer.room().set_default_input("mic");
        assert_eq!(bench.uses(2.0), is(true, "usb"));
        bench.computer.room().set_default_input("mic");
        assert_eq!(bench.uses(4.0), is(true, "mic"), "and this is a choice");
        assert!(!bench.has_given_in());
    }

    #[test]
    fn the_usual_one_may_be_unplugged() {
        let bench = Bench::new();
        bench.computer.room().set_default_input("usb");
        bench.look(0.0);
        let usb = bench.computer.room().unplug("usb");
        assert_eq!(bench.uses(2.0), is(true, "mic"));
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(4.0), is(true, "usb"), "it is there again");
        bench.computer.room().unplug("usb");
        bench.look(6.0);
        bench.everywhere.release();
        // With ours everybody would record nothing.
        assert_eq!(bench.defaults(), ["mic", "mic"]);

        // There is none at all, and then one again.
        bench.everywhere.want(true);
        bench.look(8.0);
        let mic = bench.computer.room().unplug("mic");
        assert_eq!(bench.look(10.0), (false, None));
        bench.everywhere.release();
        assert_eq!(bench.defaults(), [OUR, OUR], "there is nothing else");
        assert!(bench.everywhere.file.exists());
        bench.computer.room().devices.inputs.push(mic);
        assert_eq!(bench.uses(12.0), is(false, "mic"));
        assert_eq!(bench.defaults(), ["mic", "mic"]);
    }

    #[test]
    fn a_headset_that_is_away_gets_its_place_back() {
        let mut bench = Bench::new();
        bench.computer.room().set_default_input("usb");
        bench.look(0.0);
        let usb = bench.computer.room().unplug("usb");
        bench.look(2.0);
        bench.everywhere.release();
        assert_eq!(bench.defaults(), ["mic", "mic"]);
        // The next start still knows it, whether ours is the default then or not.
        bench.start_again(true);
        assert_eq!(bench.uses(0.0), is(true, "mic"));
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(2.0), is(true, "usb"));
        let usb = bench.computer.room().unplug("usb");
        bench.look(4.0);
        bench.everywhere.release();
        bench.start_again(false);
        assert_eq!(bench.uses(0.0), is(false, "mic"));
        let changes = bench.computer.room().changes;
        bench.look(2.0);
        assert_eq!(bench.computer.room().changes, changes);
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(4.0), is(false, "usb"));
        assert_eq!(bench.defaults(), ["usb", "usb"]);
        assert!(!bench.everywhere.file.exists());
    }

    #[test]
    fn who_chooses_another_one_while_it_is_away_means_that() {
        let mut bench = Bench::new();
        bench.computer.room().set_default_input("usb");
        bench.look(0.0);
        let usb = bench.computer.room().unplug("usb");
        let mut third = usb.clone();
        third.id = "third".into();
        bench.computer.room().devices.inputs.push(third);
        bench.everywhere.release();
        bench.start_again(true);
        let stand_in = bench.defaults()[0].clone();
        let other = if stand_in == "mic" { "third" } else { "mic" };
        bench.computer.room().set_default_input(other);
        assert_eq!(bench.uses(0.0), is(true, other));
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(2.0), is(true, other));
        bench.everywhere.release();
        assert_eq!(bench.defaults(), [other, other]);
    }

    #[test]
    fn two_that_are_plugged_in_at_once_are_no_quarrel() {
        let bench = Bench::new();
        let usb = bench.computer.room().unplug("usb");
        bench.look(0.0);
        bench.look(50.0);
        for (now, id) in [(100.0, "webcam"), (103.0, "headset")] {
            let mut new = usb.clone();
            new.id = id.into();
            bench.computer.room().devices.inputs.push(new);
            bench.computer.room().set_default_input(id);
            assert_eq!(bench.uses(now), is(true, id));
        }
        // The first one wants it back.
        bench.computer.room().set_default_input("webcam");
        assert_eq!(bench.uses(106.0), is(false, "webcam"));
        assert!(bench.has_given_in());
    }

    /// Without the headset.
    fn on_a_server(chosen: Chosen) -> (Bench, Device) {
        let bench = Bench::new();
        let usb = bench.computer.room().unplug("usb");
        bench.computer.room().chosen = Some(chosen);
        (bench, usb)
    }

    #[test]
    fn a_server_goes_on_choosing_the_best_one_by_itself() {
        let (mut bench, usb) = on_a_server(Chosen::Nobody);
        assert_eq!(bench.uses(0.0), is(true, "mic"));
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(2.0), is(true, "usb"));
        let usb = bench.computer.room().unplug("usb");
        assert_eq!(bench.uses(4.0), is(true, "mic"));
        // Also while the place is given back, and as after a crash.
        bench.everywhere.want(false);
        assert_eq!(bench.uses(6.0), is(false, "mic"));
        assert_eq!(bench.defaults(), ["mic", "mic"]);
        bench.start_again(false);
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(0.0), is(false, "usb"));
        assert_eq!(bench.defaults(), ["usb", "usb"]);
        bench.everywhere.release();
        assert_eq!(bench.computer.room().chosen, Some(Chosen::Nobody));
        assert!(!bench.everywhere.file.exists());
    }

    #[test]
    fn a_server_goes_on_waiting_for_the_chosen_one() {
        let headset = Chosen::Input("usb".into());
        let (mut bench, usb) = on_a_server(headset.clone());
        bench.computer.room().elect();
        assert_eq!(bench.uses(0.0), is(true, "mic"));
        bench.everywhere.release();
        assert_eq!(bench.computer.room().chosen, Some(headset.clone()));
        assert!(!bench.everywhere.file.exists());
        bench.start_again(true);
        bench.look(0.0);
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(2.0), is(true, "usb"));
        bench.everywhere.release();
        assert_eq!(bench.computer.room().chosen, Some(headset));
        // What is chosen by hand is a choice, though it is not the best one.
        bench.start_again(true);
        bench.look(0.0);
        bench.computer.room().set_default_input("mic");
        assert_eq!(bench.uses(2.0), is(true, "mic"));
        bench.everywhere.want(false);
        bench.look(4.0);
        // PulseAudio says so only after a few seconds.
        let usb = bench.computer.room().unplug("usb");
        bench.computer.room().chosen = Some(Chosen::Nobody);
        bench.everywhere.want(true);
        assert_eq!(bench.uses(4.2), is(true, "mic"));
        bench.computer.room().devices.inputs.push(usb);
        assert_eq!(bench.uses(6.0), is(true, "mic"));
        bench.everywhere.release();
        assert_eq!(
            bench.computer.room().chosen,
            Some(Chosen::Input("mic".into()))
        );
    }

    #[test]
    fn when_ours_is_gone_the_usual_one_takes_its_place() {
        let bench = Bench::new();
        bench.computer.room().set_default_input("usb");
        bench.look(0.0);
        bench.computer.room().unplug(OUR);
        bench.computer.room().set_default_input("mic");
        assert_eq!(bench.uses(2.0), is(false, "usb"));
        assert_eq!(bench.defaults(), ["usb", "usb"]);
        // Only once: from now on the person chooses.
        bench.computer.room().set_default_input("mic");
        assert_eq!(bench.uses(4.0), is(false, "mic"));
        assert_eq!(bench.defaults(), ["mic", "mic"]);
    }

    #[test]
    fn ours_is_given_back_even_if_somebody_had_picked_it_by_hand() {
        let bench = Bench::new();
        bench.computer.room().set_default_input(OUR);
        // Nothing is known about the others, so the kind decides.
        assert_eq!(bench.uses(0.0), is(true, "usb"));
        assert_eq!(bench.computer.room().changes, 0);
        bench.everywhere.release();
        assert_eq!(bench.defaults(), ["usb", "usb"]);
    }
}
