//! The trial, and playing what was recorded.

use super::{default, Controller};
use crate::files::Pair;
use crate::player::{Player, Tape};
use crate::slot::{Moving, Slot};
use crate::state::{Code, Event, Playback, Playing, Problem, Side, TrialState};
use crate::trial::Recording;
use std::path::PathBuf;

/// Something that the person wants to hear.
pub struct Request {
    number: u64,
    what: What,
    /// How far it has been played, from 0 to 1.
    position: f64,
}

enum What {
    Trial,
    File {
        id: u32,
        before: PathBuf,
        after: PathBuf,
    },
}

impl Controller {
    pub fn trial_record(&mut self) {
        self.complaint = None;
        // Nothing else is to be heard meanwhile.
        self.file_stop();
        self.trial_stop();
        self.take = None;
        self.recording = Some(None);
        let trial = &mut self.state.trial;
        (trial.state, trial.position) = (TrialState::Recording, 0.0);
        (trial.before, trial.after) = Default::default();
        self.input.hurry();
    }

    pub fn trial_play(&mut self, side: Side, position: f32) {
        if self.take.is_some() {
            self.complaint = None;
            self.state.trial.side = side;
            self.state.trial.state = TrialState::Playing;
            self.state.trial.position = position.clamp(0.0, 1.0);
            self.play(What::Trial, position);
        }
    }

    pub fn trial_side(&mut self, side: Side) {
        self.complaint = None;
        self.state.trial.side = side;
    }

    /// Stop to record, which leaves nothing, or to play, which leaves the position.
    pub fn trial_stop(&mut self) {
        match self.state.trial.state {
            TrialState::Recording => self.trial_clear(),
            TrialState::Playing => {
                self.play = None;
                self.state.trial.state = TrialState::Ready;
            }
            TrialState::Idle | TrialState::Ready => {}
        }
    }

    pub fn trial_clear(&mut self) {
        self.complaint = None;
        if self.state.trial.state == TrialState::Playing {
            self.play = None;
        }
        self.stop_recording();
        self.take = None;
        let trial = &mut self.state.trial;
        (trial.state, trial.position) = (TrialState::Idle, 0.0);
        (trial.before, trial.after) = Default::default();
    }

    fn stop_recording(&mut self) {
        self.recording = None;
        if let Some(input) = self.input.item() {
            input.stop_recording();
        }
    }

    pub fn file_play(&mut self, id: u32, side: Side, position: f32) {
        if let Some([before, after]) = self.files.sides(id) {
            self.trial_stop();
            self.complaint = None;
            self.state.playing = Some(Playing { id, side });
            self.play(What::File { id, before, after }, position);
        }
    }

    pub fn file_side(&mut self, side: Side) {
        self.complaint = None;
        if let Some(playing) = &mut self.state.playing {
            playing.side = side;
        }
    }

    pub fn file_stop(&mut self) {
        if self.state.playing.take().is_some() {
            self.play = None;
        }
    }

    fn play(&mut self, what: What, position: f32) {
        match what {
            // One thing at a time.
            What::Trial => self.state.playing = None,
            What::File { .. } => {}
        }
        self.requests += 1;
        let position = position.clamp(0.0, 1.0) as f64;
        self.play = Some(Request {
            number: self.requests,
            what,
            position,
        });
        self.player.hurry();
    }

    /// Record, if there is something to record from.
    pub fn advance_trial(&mut self, now: f64) {
        let problem = self
            .wanted_input(now)
            .err()
            .or(self.input.problem().cloned());
        let Some(recording) = &mut self.recording else {
            return;
        };
        let number = self.input.number();
        // A microphone that was opened anew may be another one.
        if recording
            .as_ref()
            .is_some_and(|recording| Some(recording.input) != number)
        {
            *recording = None;
        }
        let trial = &mut self.state.trial;
        if let (None, Some(number), Some(input)) = (&recording, number, self.input.item()) {
            let ring = input.record();
            let wait = (input.settled - now).max(0.0);
            let (rate, latency) = (input.rate, input.latency);
            *recording = Some(Recording::new(
                number,
                ring,
                rate,
                latency,
                trial.seconds,
                wait,
            ));
        }
        match recording {
            Some(recording) => {
                trial.position = recording.collect().min(1.0);
                [trial.before, trial.after] = recording.peaks();
                if trial.position == 1.0 {
                    (trial.state, trial.position) = (TrialState::Ready, 0.0);
                    self.take = self.recording.take().flatten().map(Recording::finish);
                    self.stop_recording();
                }
            }
            None if problem.is_some() => {
                self.trial_clear();
                // While the engine is on, it needs the microphone as well and says so itself.
                self.complaint = problem.filter(|_| !self.state.live.on);
            }
            None => trial.position = 0.0,
        }
    }

    /// Open what is to be played, and say how far it has come.
    pub fn advance_player(&mut self, now: f64) {
        let ears = default(&self.state.devices.outputs);
        let request = self.play.as_ref();
        if let Some(problem) = request.and_then(|_| self.silence(&self.player)) {
            self.trial_stop();
            self.file_stop();
            self.complaint = Some(problem);
        }
        let key = self
            .play
            .as_ref()
            .zip(ears)
            .map(|(play, ears)| (play.number, Some(ears)));
        let side = match (&self.play, &self.state.playing) {
            (
                Some(Request {
                    what: What::File { .. },
                    ..
                }),
                Some(playing),
            ) => playing.side,
            _ => self.state.trial.side,
        };
        if let Some((ticket, lost)) = self.open(|c| &mut c.player, key, now) {
            let (sound, output) = (self.sound.clone(), self.player.device());
            if let Some(tape) = self.tape() {
                self.spawn(
                    |c| &mut c.player,
                    ticket,
                    move || Player::open(&*sound, &output, tape()?, side, lost),
                );
            }
        }

        let Some(player) = self.player.item() else {
            return;
        };
        let Some(play) = &mut self.play else { return };
        player.set_side(side);
        let (position, ended) = player.position();
        let moved = position != play.position;
        play.position = position;
        let file = match &play.what {
            What::File { id, .. } => Some(*id),
            What::Trial => None,
        };
        if ended {
            self.play = None;
        }
        match file {
            None => {
                self.state.trial.position = if ended { 0.0 } else { position as f32 };
                if ended {
                    self.state.trial.state = TrialState::Ready;
                }
            }
            Some(id) => {
                if ended {
                    self.state.playing = None;
                }
                if moved || ended {
                    (self.on_event)(Event::Playback(Playback {
                        id,
                        position: position as f32,
                    }));
                }
            }
        }
    }

    /// Listening ends when there is nothing to listen with.
    pub fn advance_listening(&mut self) {
        // While the sound system does not say what there is, that may still come back.
        if !self.state.live.listening || !matches!(self.seen, Some(Ok(()))) {
            return;
        }
        if let Some(problem) = self.silence(&self.listening) {
            self.state.live.listening = false;
            self.complaint = Some(problem);
        }
    }

    /// What keeps the person from hearing what is to be played in `slot`, if anything does.
    fn silence<T: Moving>(&self, slot: &Slot<T>) -> Option<Problem> {
        let none = || Problem::new(Code::NoOutput, "There is nothing to play the sound with.");
        let has_ears = default(&self.state.devices.outputs).is_some();
        slot.problem().cloned().or((!has_ears).then(none))
    }

    /// What makes the tape that is to be played, on a thread that may wait for a disk.
    fn tape(&self) -> Option<impl FnOnce() -> Result<Box<dyn Tape>, Problem> + Send + 'static> {
        let play = self.play.as_ref()?;
        let position = play.position;
        let take = self.take.as_ref().map(|take| take.from(position));
        let sides = match &play.what {
            What::File { before, after, .. } => Some((before.clone(), after.clone())),
            What::Trial => None,
        };
        Some(move || -> Result<Box<dyn Tape>, Problem> {
            if let Some((before, after)) = sides {
                let pair = Pair::open(&before, &after, position);
                return match pair {
                    Ok(pair) => Ok(Box::new(pair)),
                    Err(failure) => Err(Problem::new(Code::Other, failure.message())),
                };
            }
            match take {
                Some(take) => Ok(Box::new(take)),
                None => Err(Problem::new(Code::Other, "There is no recording.")),
            }
        })
    }
}
