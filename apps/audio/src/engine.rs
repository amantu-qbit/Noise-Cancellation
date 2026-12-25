//! What the shell of the app calls.

use crate::controller::{lock, Change, Controller, Figures, Mail, Shared};
use crate::everywhere::Everywhere;
use crate::files;
use crate::microphone::{self, VirtualMicrophone};
use crate::scout;
use crate::sound::{self, Sound};
use crate::state::{Choices, Event, Model, Problem, Side, State};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(test)]
pub mod fake;
#[cfg(test)]
mod tests;

/// The engine room of the app.
///
/// No method waits for anything: what a call leads to is seen in the state, and what has gone
/// wrong as well. Dropping the engine closes all devices, makes the microphone of the person the
/// default again, takes the Quell microphone away where it was made on the fly, and removes clean
/// files that nobody has saved.
pub struct Engine {
    mail: Mail,
    shared: Arc<Mutex<Shared>>,
    end: Receiver<()>,
}

/// The longest that the app is kept from ending.
const FAREWELL: Duration = Duration::from_secs(3);

impl Engine {
    /// Start with what the person has chosen last time. `on_event` is called from a thread of the
    /// engine whenever there is news for the window, and should not wait for anything either.
    ///
    /// `usual` is a file, the same one at each start, in which the engine keeps what the default
    /// microphone was before it made its own the default.
    pub fn new(
        choices: Choices,
        usual: PathBuf,
        on_event: impl FnMut(Event) + Send + 'static,
    ) -> Self {
        let sound = sound::system();
        let microphone = microphone::system(sound.clone());
        Self::with(sound, microphone, [files::base(), usual], choices, on_event)
    }

    /// Make the microphone of the person the default again if an engine with the same file `usual`
    /// had no opportunity to do so, and none is running. Returns when that is done.
    pub fn tidy(usual: PathBuf) {
        let sound = sound::system();
        let microphone = microphone::system(sound.clone());
        let everywhere = Everywhere::new(sound.clone(), usual, false);
        // Whatever is not possible now has to be done by hand.
        let _ = scout::scan(&*sound, &*microphone, &everywhere);
        everywhere.release();
        microphone.close();
    }

    fn with(
        sound: Arc<dyn Sound>,
        microphone: Arc<dyn VirtualMicrophone>,
        places: [PathBuf; 2],
        choices: Choices,
        on_event: impl FnMut(Event) + Send + 'static,
    ) -> Self {
        let (mail, shared, end) =
            Controller::start(sound, microphone, places, &choices, Box::new(on_event));
        Self { mail, shared, end }
    }

    /// The state as it was told last.
    pub fn state(&self) -> State {
        lock(&self.shared).state.clone()
    }

    /// Whether anybody sees the meter. While nobody does, no work is spent on it, and the
    /// microphone is open only for others who need it. At first somebody does.
    pub fn set_watched(&self, watched: bool) {
        self.mail
            .send(move |controller| controller.watched = watched);
    }

    /// Take the noise out, or leave it in: the Quell microphone passes on what the real one hears
    /// in both cases.
    pub fn set_live(&self, on: bool) {
        self.mail.send(move |controller| controller.set_live(on));
    }

    /// Choose a microphone, or `None` for the one that the system uses.
    pub fn choose_input(&self, id: Option<String>) {
        self.mail
            .send(move |controller| controller.choose_input(id));
    }

    /// Choose where the clean sound goes, or `None` for the Quell microphone.
    pub fn choose_output(&self, id: Option<String>) {
        self.mail
            .send(move |controller| controller.choose_output(id));
    }

    /// Have the Quell microphone be the default of the system, so that all programs record from it
    /// that have not been told to use another one.
    pub fn set_every_app(&self, on: bool) {
        self.mail
            .send(move |controller| controller.set_every_app(on));
    }

    /// Lower noise by `db` at the most, from 6 to 60.
    pub fn set_limit(&self, db: f32) {
        self.mail.send(move |controller| controller.set_limit(db));
    }

    pub fn set_echo(&self, on: bool) {
        self.mail.send(move |controller| controller.set_echo(on));
    }

    /// Make the voice sound better than the microphone lets it, adapted to both.
    pub fn set_voice(&self, on: bool) {
        self.mail.send(move |controller| controller.set_voice(on));
    }

    /// Hold back others in the room who are much softer than the person, while that one pauses.
    pub fn set_only_mine(&self, on: bool) {
        self.mail
            .send(move |controller| controller.set_only_mine(on));
    }

    pub fn set_model(&self, model: Model) {
        self.mail
            .send(move |controller| controller.set_model(model));
    }

    /// Let the person hear the clean sound. Works while the engine is on.
    pub fn set_listening(&self, on: bool) {
        self.mail
            .send(move |controller| controller.set_listening(on));
    }

    /// Record a new trial, with or without the engine being on.
    pub fn trial_record(&self) {
        self.mail.send(Controller::trial_record);
    }

    /// Play the trial from `position`, from 0 to 1.
    pub fn trial_play(&self, side: Side, position: f32) {
        self.mail
            .send(move |controller| controller.trial_play(side, position));
    }

    pub fn trial_side(&self, side: Side) {
        self.mail
            .send(move |controller| controller.trial_side(side));
    }

    pub fn trial_stop(&self) {
        self.mail.send(Controller::trial_stop);
    }

    pub fn trial_clear(&self) {
        self.mail.send(Controller::trial_clear);
    }

    /// Install the Quell microphone, for which the system may ask for a password. `done` is called
    /// when that has worked or failed; the state shows the outcome as well.
    pub fn microphone_install(&self, done: impl FnOnce(Result<(), Problem>) + Send + 'static) {
        self.mail
            .send(move |controller| controller.change(Change::Install, Box::new(done)));
    }

    pub fn microphone_remove(&self, done: impl FnOnce(Result<(), Problem>) + Send + 'static) {
        self.mail
            .send(move |controller| controller.change(Change::Remove, Box::new(done)));
    }

    /// Look now whether the Quell microphone is there. When `done` is called, the state says so.
    pub fn microphone_check(&self, done: impl FnOnce() + Send + 'static) {
        self.mail
            .send(move |controller| controller.check(Box::new(done)));
    }

    /// Clean files, one after another.
    pub fn files_add(&self, paths: Vec<PathBuf>) {
        self.mail
            .send(move |controller| controller.files_add(paths));
    }

    /// Forget a file, whatever is being done with it.
    pub fn file_remove(&self, id: u32) {
        self.mail.send(move |controller| controller.file_remove(id));
    }

    /// Play a file that is done from `position`, from 0 to 1.
    pub fn file_play(&self, id: u32, side: Side, position: f32) {
        self.mail
            .send(move |controller| controller.file_play(id, side, position));
    }

    pub fn file_side(&self, side: Side) {
        self.mail.send(move |controller| controller.file_side(side));
    }

    pub fn file_stop(&self) {
        self.mail.send(Controller::file_stop);
    }

    /// Copy the clean version of a file to `path`. `done` is called when that has worked or
    /// failed.
    pub fn file_save(
        &self,
        id: u32,
        path: PathBuf,
        done: impl FnOnce(Result<(), Problem>) + Send + 'static,
    ) {
        self.mail
            .send(move |controller| controller.file_save(id, path, Box::new(done)));
    }

    /// Where the clean version of a file is: where it was saved last, or else in a folder that is
    /// gone when the app ends. Its name is a good one to offer when it is to be saved.
    pub fn file_path(&self, id: u32) -> Option<PathBuf> {
        lock(&self.shared).paths.get(&id).cloned()
    }

    /// What the live path is doing, exactly, while it runs.
    pub fn figures(&self) -> Option<Figures> {
        lock(&self.shared).figures
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.mail.send(Controller::quit);
        let _ = self.end.recv_timeout(FAREWELL);
    }
}
