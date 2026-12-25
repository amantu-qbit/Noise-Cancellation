//! The thread that decides.
//!
//! It owns the state, the devices and all streams. Whatever the person does and whatever the
//! system reports comes to it as a task in its mail; after each it compares what should be the
//! case with what is, and has streams opened and closed until both agree. It never waits for a
//! device itself.

mod files;
mod play;

use crate::clock;
use crate::everywhere::{default, Everywhere};
use crate::live::{Input, Loopback, Output, Voices};
use crate::microphone::VirtualMicrophone;
use crate::player::Player;
use crate::scout::{settle, Scout, Then, View};
use crate::slot::{Key, Moving, Slot};
use crate::sound::{mute, odd, Lost, Own, Sound};
use crate::state::{
    Choices, Code, Event, Kind, MicrophoneState, Model, Problem, State, Status, LIMITS,
};
use crate::trial::{Recording, Take};
use crate::work::{Known, Outlet, FRAME};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

/// Seconds between two states that are told. People do not see more, and a change of many things
/// in a row is told as one.
const STATE_PERIOD: f64 = 0.03;
/// Seconds between two pictures of the meter, and between two looks for the next one.
const PICTURE: f64 = 0.028;
const PICTURE_LOOK: f64 = 0.004;
/// Seconds between two looks at a stream that runs, and at one that is about to.
const PACE: f64 = 0.25;
const EAGER: f64 = 0.02;
/// Seconds until the first list of devices should be there.
const SILENCE: f64 = 10.0;
/// Seconds for which an app still counts as recording from the Quell microphone after it has
/// stopped. When a call begins, many apps close the microphone and open it again at once.
const LINGER: f64 = 3.0;
/// The longest that closing everything may take at the end.
const FAREWELL: Duration = Duration::from_secs(2);

/// Seconds for which no sound may reach the Quell microphone until its place as the default one is
/// given back. A device that is only opened anew takes less.
const SILENT: f64 = 3.0;

/// Something for the controller to do.
type Task = Box<dyn FnOnce(&mut Controller) + Send>;

/// Is told what has come of something that takes time.
pub type Done = Box<dyn FnOnce(Result<(), Problem>) + Send>;

/// The way to the controller for everybody who has orders or news.
#[derive(Clone)]
pub struct Mail(Sender<Task>);

impl Mail {
    pub fn send(&self, task: impl FnOnce(&mut Controller) + Send + 'static) {
        // Fails only when the app ends.
        let _ = self.0.send(Box::new(task));
    }
}

/// What everybody may look at without asking the controller.
pub struct Shared {
    pub state: State,
    pub figures: Option<Figures>,
    /// Where the clean version of a file is.
    pub paths: HashMap<u32, PathBuf>,
}

/// What the live path is doing, for whoever wants to know exactly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Figures {
    /// Rate at which the sound is cleaned, in Hz.
    pub rate: u32,
    /// The part of the time that the work takes, from 0 to 1.
    pub load: f64,
    /// Seconds from the callback of the microphone to that of the output, without the delay of
    /// the engine. 0 while nothing is played.
    pub delay: f64,
    /// Seconds of these by which the microphone is held back, because the echo of the
    /// loudspeakers comes before it is known what they play.
    pub held: f64,
    /// Whether the microphone hears the loudspeakers at all, as far as that is known by now.
    pub echo: bool,
    /// Seconds that the engine adds.
    pub engine_delay: f64,
    /// By how much the clock of the microphone is faster than that of the output, as a ratio.
    pub drift: f64,
    /// Times that the sound broke off since the output was opened.
    pub gaps: u32,
}

/// What can be done to the Quell microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Install,
    Remove,
}

pub fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A microphone and an output by their ids, and whether the output is worn on the ears: a socket
/// often keeps its name when headphones are plugged in.
type Pair = ([String; 2], bool);

pub struct Controller {
    pub state: State,
    shared: Arc<Mutex<Shared>>,
    on_event: Box<dyn FnMut(Event) + Send>,
    mail: Mail,
    sound: Arc<dyn Sound>,
    microphone: Arc<dyn VirtualMicrophone>,
    scout: Scout,
    everywhere: Arc<Everywhere>,
    /// What came of the last look for devices, if there was one.
    seen: Option<Result<(), Problem>>,
    /// Names of all devices that were ever seen, by id.
    names: HashMap<String, String>,
    /// The output that was the default before.
    usual: Option<String>,
    /// What was found out about the echo of an output in a microphone.
    echoes: HashMap<Pair, Known>,
    /// Whether the output that is listened to was one that is worn, when it was looked at last.
    worn: bool,
    /// What has been learned about the voice through each microphone.
    voices: Voices,
    /// Whether the Quell microphone is being installed or removed, and which of both.
    changing: Option<Change>,
    /// What to do when the state has been told.
    then: Vec<Then>,

    input: Slot<Input>,
    main: Slot<Output>,
    listening: Slot<Output>,
    speakers: Slot<Loopback>,
    player: Slot<Player>,
    /// Whether the person has heard anything since listening was switched on, and since when there
    /// has been nothing to listen with.
    heard: bool,
    silent: Option<f64>,
    /// Why the wish of the person cannot be fulfilled even before any stream is opened.
    obstacle: Option<Problem>,
    /// Since when nothing can be recorded, or passed on to the Quell microphone, and whether that
    /// has been tried. If so, only another attempt can show that it is over.
    trouble: Option<f64>,
    tried: bool,
    /// Why nothing has come of what the person did last. Whatever is done next takes it away.
    complaint: Option<Problem>,

    /// The recording that the person wants, as soon as there is a microphone.
    recording: Option<Option<Recording>>,
    take: Option<Take>,
    play: Option<play::Request>,
    requests: u64,
    files: files::Files,

    /// Whether anybody looks at the pictures.
    pub watched: bool,
    /// Until when an app counts as recording from the Quell microphone.
    call_ends: f64,
    began: f64,
    /// When to look for the next picture, to tell the next state, and to look at the streams.
    picture_due: f64,
    state_due: f64,
    look_due: f64,
    quit: bool,
}

impl Controller {
    /// Start the thread. The last channel is closed when it has ended. Clean files are kept in
    /// `base`, and in the file `usual` what was the default microphone before ours.
    pub fn start(
        sound: Arc<dyn Sound>,
        microphone: Arc<dyn VirtualMicrophone>,
        [base, usual]: [PathBuf; 2],
        choices: &Choices,
        on_event: Box<dyn FnMut(Event) + Send>,
    ) -> (Mail, Arc<Mutex<Shared>>, Receiver<()>) {
        let state = State::new(choices);
        let shared = Shared {
            state: state.clone(),
            figures: None,
            paths: HashMap::new(),
        };
        let shared = Arc::new(Mutex::new(shared));
        let (sender, inbox) = channel();
        let mail = Mail(sender);
        let everywhere = Everywhere::new(sound.clone(), usual, claims(&state));
        let everywhere = Arc::new(everywhere);
        let controller = Self {
            state,
            shared: shared.clone(),
            on_event,
            scout: Scout::start(
                sound.clone(),
                microphone.clone(),
                everywhere.clone(),
                mail.clone(),
            ),
            everywhere,
            mail: mail.clone(),
            sound,
            microphone,
            seen: None,
            names: HashMap::new(),
            usual: None,
            echoes: HashMap::new(),
            worn: false,
            voices: Voices::default(),
            changing: None,
            then: Vec::new(),
            input: Slot::default(),
            main: Slot::default(),
            listening: Slot::default(),
            speakers: Slot::default(),
            player: Slot::default(),
            heard: false,
            silent: None,
            obstacle: None,
            trouble: None,
            tried: false,
            complaint: None,
            recording: None,
            take: None,
            play: None,
            requests: 0,
            files: files::Files::new(base),
            watched: true,
            call_ends: 0.0,
            began: clock::now(),
            picture_due: 0.0,
            state_due: 0.0,
            look_due: 0.0,
            quit: false,
        };
        let (ended, end) = channel();
        let thread = thread::Builder::new().name("quell control".into());
        let run = move || {
            controller.run(inbox);
            drop(ended);
        };
        thread.spawn(run).expect("the system has room for a thread");
        (mail, shared, end)
    }

    fn run(mut self, inbox: Receiver<Task>) {
        while !self.quit {
            let now = clock::now();
            if now >= self.look_due {
                self.look_due = self.look(now).map_or(f64::INFINITY, |pause| now + pause);
            }
            self.show_picture(now);
            let due = self.look_due.min(self.picture_due);
            // A year is as good as for ever, and does not overflow.
            let pause = (due - clock::now()).clamp(0.0, 3e7);
            let mut task = match inbox.recv_timeout(Duration::from_secs_f64(pause)) {
                Ok(task) => Some(task),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            while let Some(next) = task {
                next(&mut self);
                self.look_due = 0.0;
                task = inbox.try_recv().ok();
            }
        }
        self.close();
    }

    /// The app ends.
    pub fn quit(&mut self) {
        self.quit = true;
    }

    /// Close everything, and leave nothing behind.
    fn close(self) {
        let Self {
            input,
            main,
            listening,
            speakers,
            player,
            microphone,
            everywhere,
            files,
            ..
        } = self;
        let (done, wait) = channel::<()>();
        // Outputs and players fade out, all at the same time.
        let streams: [Box<dyn FnOnce() + Send>; 5] = [
            // Does not wait for any of them: people would record nothing afterwards.
            Box::new(move || everywhere.release()),
            Box::new(|| drop(main)),
            Box::new(|| drop(listening)),
            Box::new(|| drop(player)),
            Box::new(|| drop((input, speakers))),
        ];
        let close = move || {
            thread::scope(|scope| streams.map(|close| scope.spawn(close)).map(|_| ()));
            microphone.close();
            files.close();
            drop(done);
        };
        if thread::Builder::new()
            .name("quell farewell".into())
            .spawn(close)
            .is_ok()
        {
            // A driver that hangs shall not keep the app from ending.
            let _ = wait.recv_timeout(FAREWELL);
        }
    }

    /// Bring everything up to date, and tell in how many seconds that has to happen again if
    /// nothing else happens.
    fn look(&mut self, now: f64) -> Option<f64> {
        self.input.watch(now);
        self.main.watch(now);
        self.listening.watch(now);
        self.speakers.watch(now);
        self.player.watch(now);
        self.advance_trial(now);
        self.advance_player(now);
        let losing = self.advance_listening(now);
        self.advance_files();
        if self.state.microphone.in_use {
            self.call_ends = now + LINGER;
        }
        let silence = self.watch_silence(now);
        self.arrange(now);
        self.judge(now);
        let state = self.tell(now);

        let paces = [
            pace(&self.input),
            pace(&self.main),
            pace(&self.listening),
            pace(&self.speakers),
            pace(&self.player),
        ];
        let playing = self.player.number().map(|_| STATE_PERIOD);
        let recording = self.recording.as_ref().map(|_| 0.05);
        let waiting = self.seen.is_none().then_some(PACE);
        let over = self.is_called(now) && !self.state.microphone.in_use;
        let lingering = over.then_some(self.call_ends - now);
        let pauses = paces.into_iter().chain([
            state, playing, recording, waiting, lingering, losing, silence,
        ]);
        pauses.flatten().min_by(f64::total_cmp)
    }

    /// Whether an app records from the Quell microphone, or has done so a moment ago.
    fn is_called(&self, now: f64) -> bool {
        self.state.live.output.is_none() && now < self.call_ends
    }

    /// Whether anybody needs the microphone. It is not open otherwise: the computer shows that it
    /// is, and people are right to ask what for.
    fn is_needed(&self, now: f64) -> bool {
        let live = &self.state.live;
        // Whether somebody listens to an output that the person has chosen, nobody can know.
        let on = live.on && (self.watched || live.listening || live.output.is_some());
        on || self.is_called(now) || self.recording.is_some() || self.is_silent(now)
    }

    /// See whether the Quell microphone could deliver any sound, and tell in how many seconds its
    /// place as the default one has to be given back if not. Every app would record nothing
    /// otherwise, although it may get on with the usual microphone.
    fn watch_silence(&mut self, now: f64) -> Option<f64> {
        let claims = claims(&self.state) && self.changing.is_none();
        // Without a list of devices or the Quell microphone the place is not taken anyway.
        let is_ready = self.state.microphone.state == MicrophoneState::Ready;
        if !(claims && is_ready && matches!(self.seen, Some(Ok(())))) {
            (self.trouble, self.tried) = (None, false);
            return None;
        }
        let failed = self.input.problem().or(self.main.problem()).is_some();
        self.tried |= failed;
        if failed || self.wanted_input(now).is_err() {
            self.trouble = self.trouble.or(Some(now));
        } else if !self.tried || (self.input.moves() && self.main.moves()) {
            (self.trouble, self.tried) = (None, false);
        }
        let left = self.trouble? + SILENT - now;
        (left > 0.0).then_some(left)
    }

    /// Whether that is the case. Then the microphone is tried until it works, whether an app
    /// records or not: none does so from ours any more.
    fn is_silent(&self, now: f64) -> bool {
        self.trouble.is_some_and(|since| now - since >= SILENT)
    }

    /// Compare what should be open with what is.
    fn arrange(&mut self, now: f64) {
        let claims = claims(&self.state) && self.changing.is_none();
        if self.everywhere.want(claims && !self.is_silent(now)) {
            self.scout.look(None);
        }
        let live = self.state.live.on;
        let flows = live || self.is_called(now) || self.is_silent(now);
        let output = self.wanted_output();
        let mut input = self.wanted_input(now);
        self.obstacle = input.as_ref().err().or(output.as_ref().err()).cloned();
        if !self.is_needed(now) {
            input = Ok(None);
        }
        let input = input.ok().flatten().map(|id| (0, Some(id)));
        if let Some((ticket, lost)) = self.open(|c| &mut c.input, input, now) {
            let (sound, id) = (self.sound.clone(), self.input.device());
            let live = &self.state.live;
            let amounts = (live.limit_db, live.voice, live.only_mine);
            let method = self.method();
            let voices = self.voices.clone();
            self.spawn(
                |c| &mut c.input,
                ticket,
                move || Input::open(&*sound, id, method, amounts, voices, lost),
            );
        }

        // Everything else hangs on the microphone, and is opened anew when that is.
        let number = self.input.number();
        let ears = default(&self.state.devices.outputs);
        let main = number.filter(|_| flows).zip(output.ok());
        let heard = main.as_ref().and_then(|(_, output)| output.clone());
        // Whoever hears the clean sound already does not want to hear it twice.
        let ears_free = ears.clone().filter(|ears| Some(ears) != heard.as_ref());
        let listening = number
            .filter(|_| live && self.state.live.listening)
            .zip(ears_free);
        let overheard = listening.is_some() || (heard.is_some() && heard == ears);
        let speakers = number.filter(|_| self.state.live.echo).zip(ears);
        let some = |(number, id)| (number, Some(id));

        if let Some((ticket, lost)) = self.open(|c| &mut c.main, main, now) {
            let id = self.main.key().and_then(|(_, id)| id.clone());
            let (sound, microphone) = (self.sound.clone(), self.microphone.clone());
            self.open_output(
                |c| &mut c.main,
                ticket,
                move |begin| match id {
                    Some(id) => sound.play(&id, begin, lost),
                    None => microphone.play(begin, lost),
                },
            );
        }
        if let Some((ticket, lost)) = self.open(|c| &mut c.listening, listening.map(some), now) {
            let (sound, id) = (self.sound.clone(), self.listening.device());
            self.open_output(
                |c| &mut c.listening,
                ticket,
                move |begin| sound.play_own(Own::Voice, &id, begin, lost),
            );
        }
        if let Some((ticket, lost)) = self.open(|c| &mut c.speakers, speakers.map(some), now) {
            let (sound, id) = (self.sound.clone(), self.speakers.device());
            let pair = self.pair();
            self.worn = pair.1;
            // The first words of an echo would get through if nobody expected it. But where the
            // system itself speaks of headphones, there will be none.
            let known = self.echoes.get(&pair).copied().unwrap_or(Known {
                there: !self.worn,
                held: 0,
            });
            if let Some(rate) = self.input.item().map(|input| input.rate) {
                self.spawn(
                    |c| &mut c.speakers,
                    ticket,
                    move || Loopback::open(&*sound, id, rate, known, lost),
                );
            }
        }

        // Tell the worker what is there.
        let watched = self.watched && live;
        let method = self.method();
        let pair = self.pair();
        let Some(input) = self.input.item() else {
            return;
        };
        input.connect(Outlet::Main, self.main.item());
        input.connect(Outlet::Listening, self.listening.item());
        input.hear(self.speakers.item());
        input.worker.tidy();
        input.worker.set_limit(self.state.live.limit_db);
        input.worker.set_voice(self.state.live.voice);
        input.worker.set_only_mine(self.state.live.only_mine);
        input.worker.set_raw(!live);
        input.worker.set_overheard(overheard);
        input.worker.set_watched(watched);
        // In the middle of a recording a change would shift one side against the other.
        if input.method != method && self.recording.is_none() {
            input.change_method(method, self.state.live.limit_db);
        }
        if let Some(known) = self.speakers.item().map(|speakers| speakers.echo.known()) {
            if pair.1 == self.worn {
                self.echoes.insert(pair, known);
            } else {
                // The headphones were pulled out of a computer that goes on with its loudspeakers
                // under the same name, or the other way round.
                self.worn = pair.1;
                input.worker.expect_echo(!self.worn);
            }
        }
    }

    /// The microphone and the output whose echo it may hear.
    fn pair(&self) -> Pair {
        let id = self.speakers.device();
        let mut outputs = self.state.devices.outputs.iter();
        let worn = outputs.any(|device| device.id == id && device.kind == Kind::Headset);
        ([self.input.device(), id], worn)
    }

    /// How the sound is to be cleaned. If it cannot be known what the loudspeakers play, their echo
    /// is not looked for either: that is better for the voice.
    fn method(&self) -> (Model, bool) {
        let live = &self.state.live;
        (live.model, live.echo && self.speakers.problem().is_none())
    }

    /// Say what `slot` should hold. If something has to be opened for that, its number is
    /// returned, and what to call when it ends by itself.
    fn open<T: Moving>(
        &mut self,
        slot: fn(&mut Self) -> &mut Slot<T>,
        key: Option<Key>,
        now: f64,
    ) -> Option<(u64, Lost)> {
        let ticket = slot(self).want(key, now)?;
        let mail = self.mail.clone();
        let lost = move |problem| {
            mail.send(move |controller| {
                slot(controller).lost(ticket, problem, clock::now());
                // The device may be gone, or another one the default.
                controller.scout.look(None);
            });
        };
        Some((ticket, Box::new(lost)))
    }

    /// Fill `slot` with what `open` returns, on a thread of its own.
    fn spawn<T: Moving>(
        &self,
        slot: fn(&mut Self) -> &mut Slot<T>,
        ticket: u64,
        open: impl FnOnce() -> Result<T, Problem> + Send + 'static,
    ) {
        let errand = Errand {
            mail: self.mail.clone(),
            slot,
            ticket,
            result: None,
        };
        let run = move || errand.end(open());
        let _ = thread::Builder::new().name("quell open".into()).spawn(run);
    }

    /// Fill `slot` with an output for the sound of the microphone.
    fn open_output(
        &mut self,
        slot: fn(&mut Self) -> &mut Slot<Output>,
        ticket: u64,
        play: impl FnOnce(
                crate::sound::Begin<u32, Box<dyn crate::sound::Supply>>,
            ) -> Result<crate::sound::Stream, Problem>
            + Send
            + 'static,
    ) {
        let Some(input) = self.input.item() else {
            return;
        };
        let (rate, progress) = (input.rate, input.progress.clone());
        self.spawn(slot, ticket, move || Output::open(play, rate, progress));
    }

    /// The microphone to be used: none as long as nobody knows which there are.
    fn wanted_input(&self, now: f64) -> Result<Option<String>, Problem> {
        match &self.seen {
            None if now - self.began < SILENCE => return Ok(None),
            None => return Err(mute()),
            Some(Err(problem)) => return Err(problem.clone()),
            Some(Ok(())) => {}
        }
        let inputs = &self.state.devices.inputs;
        match &self.state.live.input {
            None => match default(inputs) {
                Some(id) => Ok(Some(id)),
                None => Err(Problem::new(
                    Code::NoMicrophone,
                    "No microphone is connected.",
                )),
            },
            Some(id) if inputs.iter().any(|device| device.id == *id) => Ok(Some(id.clone())),
            Some(id) => Err(self.gone(Code::MicrophoneLost, "microphone", id)),
        }
    }

    /// The output for the other apps: a device, or none for the Quell microphone.
    fn wanted_output(&self) -> Result<Option<String>, Problem> {
        match &self.state.live.output {
            // Nobody knows yet what there is.
            _ if self.seen.is_none() => Ok(None),
            None if self.state.microphone.state == MicrophoneState::Ready
                && self.changing.is_none() =>
            {
                Ok(None)
            }
            None => Err(Problem::new(
                Code::NoOutput,
                "The Quell microphone is not set up yet.",
            )),
            Some(id)
                if self
                    .state
                    .devices
                    .outputs
                    .iter()
                    .any(|device| device.id == *id) =>
            {
                Ok(Some(id.clone()))
            }
            Some(id) => Err(self.gone(Code::NoOutput, "output", id)),
        }
    }

    /// A chosen device is not there.
    fn gone(&self, code: Code, what: &str, id: &str) -> Problem {
        let message = match self.names.get(id) {
            Some(name) => format!("The {what} “{name}” was disconnected."),
            None => format!("The chosen {what} is not connected."),
        };
        Problem::new(code, message)
    }

    /// Say how things are.
    fn judge(&mut self, now: f64) {
        let (on, needed) = (self.state.live.on, self.is_needed(now));
        let mut problem = None;
        if (on && needed) || self.is_called(now) || self.is_silent(now) {
            let slots = self.input.problem().or(self.main.problem());
            problem = self.obstacle.as_ref().or(slots);
        }
        // Trouble that has just begun matters more than what the person has tried before.
        if problem.is_some() && self.state.live.status != Status::Error {
            self.complaint = None;
        }
        let complaint = self.complaint.as_ref();
        // While the engine is on, its status is about the call alone.
        let status = match problem.or(complaint.filter(|_| !on)) {
            Some(_) => Status::Error,
            None if !on => Status::Off,
            None if !needed => Status::Waiting,
            None if self.input.moves() && self.main.moves() => Status::Running,
            None => Status::Starting,
        };
        let error = complaint.or(problem).cloned();
        let removes = self.input.item().is_some_and(|input| input.method.1);
        let live = &mut self.state.live;
        (live.status, live.error) = (status, error);
        let reached = self.speakers.moves()
            && (self.speakers.item()).is_some_and(|speakers| !speakers.echo.is_missed());
        live.echo_active = live.on && removes && reached;
    }

    /// Tell what the sound looks like, if it is time. That it has nowhere to go does not matter:
    /// whoever sets the app up wants to see that the microphone works.
    fn show_picture(&mut self, now: f64) {
        if !self.watched || !self.state.live.on || !self.input.moves() {
            self.picture_due = f64::INFINITY;
        } else if now >= self.picture_due || self.picture_due == f64::INFINITY {
            let picture = self
                .input
                .item()
                .and_then(|input| input.worker.pictures().latest());
            self.picture_due = now
                + if picture.is_some() {
                    PICTURE
                } else {
                    PICTURE_LOOK
                };
            if let Some(picture) = picture {
                (self.on_event)(Event::Meter(picture));
            }
        }
    }

    /// Tell the state, if it has changed, or in how many seconds that may be done.
    fn tell(&mut self, now: f64) -> Option<f64> {
        let mut shared = lock(&self.shared);
        if let (Some(input), Some(output)) = (self.input.item(), self.main.item()) {
            let gauge = output.gauge();
            let echo = self.speakers.item().map(|speakers| speakers.echo.known());
            shared.figures = Some(Figures {
                rate: input.rate,
                load: input.worker.load(),
                delay: gauge.delay,
                held: echo.map_or(0, |echo| echo.held) as f64 * FRAME,
                echo: echo.is_some_and(|echo| echo.there),
                engine_delay: input.latency as f64 / input.rate as f64,
                drift: gauge.drift,
                gaps: gauge.gaps,
            });
        } else {
            shared.figures = None;
        }
        if shared.state != self.state {
            if now < self.state_due {
                return Some(self.state_due - now);
            }
            self.state_due = now + STATE_PERIOD;
            shared.state = self.state.clone();
            drop(shared);
            (self.on_event)(Event::State(self.state.clone()));
        }
        self.then.drain(..).for_each(|then| then());
        None
    }

    /// The scout has looked around: here is what is new, and what to do when that is told.
    pub fn see(&mut self, news: Option<View>, then: Option<Then>) {
        self.then.extend(then);
        let Some(view) = news else { return };
        let (mut devices, mut microphone, outcome, seen) = match view {
            Ok((devices, microphone, outcome)) => (devices, microphone, outcome, Ok(())),
            Err(problem) => {
                let missing = MicrophoneState::Missing;
                let microphone = self.state.microphone.clone();
                let microphone = crate::state::Microphone {
                    state: missing,
                    ..microphone
                };
                let (devices, outcome) = Default::default();
                (devices, microphone, outcome, Err(problem))
            }
        };
        self.seen = Some(seen);
        settle(&mut devices.outputs, &mut self.usual);
        for device in devices.inputs.iter().chain(&devices.outputs) {
            self.names.insert(device.id.clone(), device.name.clone());
        }
        if self.changing == Some(Change::Install) {
            microphone.state = MicrophoneState::Installing;
        }
        self.state.devices = devices;
        self.state.microphone = microphone;
        let live = &mut self.state.live;
        live.every_app &= !outcome.given_in;
        live.every_app_active = outcome.active;
        self.hurry();
    }

    /// Something has changed for the better, perhaps: try again at once what has failed.
    fn hurry(&mut self) {
        self.input.hurry();
        self.main.hurry();
        self.listening.hurry();
        self.speakers.hurry();
    }

    pub fn set_live(&mut self, on: bool) {
        self.complaint = None;
        self.state.live.on = on;
        if on {
            self.hurry();
        } else {
            self.state.live.listening = false;
        }
    }

    pub fn choose_input(&mut self, id: Option<String>) {
        self.complaint = None;
        self.state.live.input = id;
    }

    pub fn choose_output(&mut self, id: Option<String>) {
        self.complaint = None;
        self.state.live.output = id;
    }

    pub fn set_voice(&mut self, on: bool) {
        self.complaint = None;
        self.state.live.voice = on;
    }

    pub fn set_only_mine(&mut self, on: bool) {
        self.complaint = None;
        self.state.live.only_mine = on;
    }

    pub fn set_every_app(&mut self, on: bool) {
        self.complaint = None;
        self.state.live.every_app = on;
    }

    pub fn set_limit(&mut self, db: f32) {
        self.complaint = None;
        if db.is_finite() {
            self.state.live.limit_db = db.clamp(LIMITS[0], LIMITS[1]);
        }
    }

    pub fn set_echo(&mut self, on: bool) {
        self.complaint = None;
        self.state.live.echo = on;
    }

    pub fn set_model(&mut self, model: Model) {
        self.complaint = None;
        self.state.live.model = model;
    }

    pub fn set_listening(&mut self, on: bool) {
        self.complaint = None;
        (self.heard, self.silent) = (false, None);
        self.state.live.listening = on && self.state.live.on;
    }

    /// Install the Quell microphone, or remove it. Nothing is played to it meanwhile.
    pub fn change(&mut self, change: Change, done: Done) {
        if self.changing.is_some() {
            let message = "The Quell microphone is being set up already.";
            return done(Err(Problem::new(Code::Busy, message)));
        }
        self.changing = Some(change);
        if change == Change::Install {
            self.state.microphone.state = MicrophoneState::Installing;
        }
        let (microphone, mail) = (self.microphone.clone(), self.mail.clone());
        let everywhere = self.everywhere.clone();
        let run = move || {
            everywhere.release();
            let result = match change {
                Change::Install => microphone.install(),
                Change::Remove => microphone.remove(),
            };
            mail.send(move |controller| {
                controller.changing = None;
                // What is the case now is for the next look to say.
                controller.scout.look(Some(Box::new(move || done(result))));
            });
        };
        if thread::Builder::new()
            .name("quell install".into())
            .spawn(run)
            .is_err()
        {
            self.changing = None;
        }
    }

    /// Look now whether the Quell microphone is there.
    pub fn check(&mut self, then: Then) {
        self.scout.look(Some(then));
    }
}

/// The opening of a stream. Whatever happens to it, its slot hears of the end: also when the
/// system has no thread for it, or when it breaks off in the middle.
struct Errand<T: Moving> {
    mail: Mail,
    slot: fn(&mut Controller) -> &mut Slot<T>,
    ticket: u64,
    result: Option<Result<T, Problem>>,
}

impl<T: Moving> Errand<T> {
    fn end(mut self, result: Result<T, Problem>) {
        self.result = Some(result);
    }
}

impl<T: Moving> Drop for Errand<T> {
    fn drop(&mut self) {
        let (slot, ticket) = (self.slot, self.ticket);
        let result = self.result.take().unwrap_or_else(|| Err(odd()));
        self.mail
            .send(move |controller| slot(controller).opened(ticket, result, clock::now()));
    }
}

/// Whether the Quell microphone shall be the default, as far as that is up to the person.
fn claims(state: &State) -> bool {
    state.live.every_app && state.live.output.is_none()
}

/// Seconds until the slot has to be looked at again.
fn pace<T: Moving>(slot: &Slot<T>) -> Option<f64> {
    slot.busy().then(|| if slot.moves() { PACE } else { EAGER })
}
