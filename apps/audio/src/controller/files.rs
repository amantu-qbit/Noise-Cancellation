//! Files, which are cleaned one after another.

use super::{lock, Controller, Done};
use crate::files::{clean, remove, tidy, Decoder, Failure, Folder};
use crate::files::{Report, Settings, Sides, Trouble};
use crate::priority;
use crate::state::{Code, File, FileState, Problem};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{fs, io, thread};

/// Time between two reports of a file that is being cleaned.
const REPORTS: Duration = Duration::from_millis(100);

/// What belongs to the files besides what the window shows.
pub struct Files {
    entries: BTreeMap<u32, Entry>,
    /// Number of the last file. None is given twice, since news of a file that was removed may
    /// still come in.
    last: u32,
    /// Where the clean files are until they are saved. Made with the first file, in `base`.
    folder: Option<Arc<Folder>>,
    base: PathBuf,
}

struct Entry {
    /// The file and where its clean version will be.
    sides: Sides,
    /// Whether it is known to hold sound.
    probed: bool,
    /// Set when nobody wants it any more.
    stop: Arc<AtomicBool>,
}

impl Files {
    pub fn new(base: PathBuf) -> Self {
        // What is left from a crash may be large.
        let left = base.clone();
        let tidy = move || tidy(&left);
        let _ = thread::Builder::new().name("quell tidy".into()).spawn(tidy);
        Self {
            entries: BTreeMap::new(),
            last: 0,
            folder: None,
            base,
        }
    }

    /// Where the file `id` and its clean version are.
    pub fn sides(&self, id: u32) -> Option<Sides> {
        let entry = self.entries.get(&id)?;
        entry.sides.after.exists().then(|| entry.sides.clone())
    }

    /// Stop all work and remove what nobody has saved.
    pub fn close(self) {
        for entry in self.entries.values() {
            entry.stop.store(true, Relaxed);
        }
        let mut folder = self.folder;
        let begun = Instant::now();
        // Whoever works on a file holds the folder until he has noticed. The last one removes it.
        while let Some(Err(held)) = folder.map(Arc::try_unwrap) {
            if begun.elapsed() > Duration::from_secs(1) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
            folder = Some(held);
        }
    }
}

impl Controller {
    pub fn files_add(&mut self, paths: Vec<PathBuf>) {
        self.complaint = None;
        if self.files.folder.is_none() {
            self.files.folder = Folder::new(&self.files.base).ok().map(Arc::new);
        }
        let mut new = Vec::new();
        for path in paths {
            self.files.last += 1;
            let id = self.files.last;
            let name = path.file_name().unwrap_or(path.as_os_str());
            let mut file = File {
                id,
                name: name.to_string_lossy().into_owned(),
                duration: None,
                state: FileState::Waiting,
                progress: 0.0,
                error: None,
                removed_db: None,
                saved: false,
                before: Vec::new(),
                after: Vec::new(),
            };
            match &self.files.folder {
                Some(folder) => {
                    // Each in a folder of its own, since names may come twice.
                    let sides = Sides {
                        before: path.clone(),
                        after: folder.path().join(id.to_string()).join(clean_name(&path)),
                        map: Arc::default(),
                    };
                    let entry = Entry {
                        sides,
                        probed: false,
                        stop: Arc::default(),
                    };
                    self.files.entries.insert(id, entry);
                    new.push((id, path));
                }
                None => {
                    file.state = FileState::Failed;
                    let message = "Quell found no place on the disk for clean files.";
                    file.error = Some(message.into());
                }
            }
            self.state.files.push(file);
        }
        let mail = self.mail.clone();
        let probe = move || {
            for (id, path) in new {
                let found = attempt(|| {
                    let decoder = Decoder::open(&path).map_err(Trouble::Reading)?;
                    let length = decoder.length();
                    Ok(length.map(|length| length as f64 / decoder.rate() as f64))
                });
                mail.send(move |controller| {
                    let Some(file) = controller.file(id) else {
                        return;
                    };
                    match found {
                        Ok(duration) => file.duration = duration,
                        Err(trouble) => fail(file, trouble),
                    }
                    if let Some(entry) = controller.files.entries.get_mut(&id) {
                        entry.probed = true;
                    }
                });
            }
        };
        let _ = thread::Builder::new()
            .name("quell probe".into())
            .spawn(probe);
    }

    pub fn file_remove(&mut self, id: u32) {
        self.complaint = None;
        if self.state.playing.is_some_and(|playing| playing.id == id) {
            self.file_stop();
        }
        self.state.files.retain(|file| file.id != id);
        lock(&self.shared).paths.remove(&id);
        if let Some(entry) = self.files.entries.remove(&id) {
            entry.stop.store(true, Relaxed);
            // Whoever still cleans it removes it himself.
            thread::spawn(move || entry.sides.after.parent().map(remove));
        }
    }

    /// Copy the clean version of a file to `path`.
    pub fn file_save(&mut self, id: u32, path: PathBuf, done: Done) {
        self.complaint = None;
        let Some(sides) = self.files.sides(id) else {
            let message = "There is no clean version of this file.";
            return done(Err(Problem::new(Code::Other, message)));
        };
        let mail = self.mail.clone();
        thread::spawn(move || {
            let saved = save(&sides.after, &path);
            mail.send(move |controller| {
                if let (Ok(()), Some(file)) = (&saved, controller.file(id)) {
                    file.saved = true;
                    lock(&controller.shared).paths.insert(id, path);
                }
                let done = move || {
                    done(saved.map_err(|error| Problem::new(Code::Other, unwritten(&error))));
                };
                controller.then.push(Box::new(done));
            });
        });
    }

    fn file(&mut self, id: u32) -> Option<&mut File> {
        self.state.files.iter_mut().find(|file| file.id == id)
    }

    /// Begin with the next file when the one before is done.
    pub fn advance_files(&mut self) {
        let files = &mut self.state.files;
        if files.iter().any(|file| file.state == FileState::Working) {
            return;
        }
        let entries = &self.files.entries;
        let ready = |file: &&mut File| {
            file.state == FileState::Waiting && entries.get(&file.id).is_some_and(|e| e.probed)
        };
        let Some(file) = files.iter_mut().find(ready) else {
            return;
        };
        let (Some(entry), Some(folder)) = (entries.get(&file.id), &self.files.folder) else {
            return;
        };
        file.state = FileState::Working;
        let live = &self.state.live;
        let job = Job {
            id: file.id,
            sides: entry.sides.clone(),
            stop: entry.stop.clone(),
            settings: Settings {
                model: live.model,
                limit_db: live.limit_db,
                voice: live.voice,
            },
            _folder: folder.clone(),
        };
        let mail = self.mail.clone();
        let run = move || {
            priority::lower();
            let id = job.id;
            let result = job.run(|report| {
                mail.send(move |controller| controller.report(id, report));
            });
            mail.send(move |controller| controller.finish(id, result));
        };
        let _ = thread::Builder::new().name("quell files".into()).spawn(run);
    }

    fn report(&mut self, id: u32, report: Report) {
        if let Some(file) = self.file(id) {
            file.progress = report.progress;
            (file.before, file.after) = (report.before, report.after);
        }
    }

    fn finish(&mut self, id: u32, result: Result<Report, Trouble>) {
        let Some(file) = self.file(id) else { return };
        match result {
            Ok(mut report) => {
                file.state = FileState::Done;
                (file.duration, file.removed_db) = (report.duration, report.removed_db);
                file.error = report.harm.map(Into::into);
                if let Some(entry) = self.files.entries.get_mut(&id) {
                    entry.sides.map = std::mem::take(&mut report.map).into();
                    let path = entry.sides.after.clone();
                    lock(&self.shared).paths.insert(id, path);
                }
                self.report(id, report);
            }
            Err(trouble) => fail(file, trouble),
        }
    }
}

/// A file that is to be cleaned.
struct Job {
    id: u32,
    sides: Sides,
    stop: Arc<AtomicBool>,
    settings: Settings,
    /// The folder has to be there until the work has stopped.
    _folder: Arc<Folder>,
}

impl Job {
    fn run(&self, tell: impl Fn(Report)) -> Result<Report, Trouble> {
        let Sides { before, after, .. } = &self.sides;
        if let Some(folder) = after.parent() {
            fs::create_dir_all(folder).map_err(Trouble::Writing)?;
        }
        let mut told = Instant::now();
        let result = attempt(|| {
            clean(before, after, self.settings, &mut |progress| {
                if told.elapsed() >= REPORTS {
                    told = Instant::now();
                    tell(progress.report());
                }
                !self.stop.load(Relaxed)
            })
        });
        if result.is_err() || self.stop.load(Relaxed) {
            after.parent().map(remove);
        }
        result
    }
}

/// Copy a file. What was at `to` before stays as it is until everything is there.
fn save(from: &Path, to: &Path) -> io::Result<()> {
    static SAVED: AtomicU32 = AtomicU32::new(0);
    // The name of the file may already be as long as the disk allows, so it is not a part of
    // this one.
    let (process, number) = (std::process::id(), SAVED.fetch_add(1, Relaxed));
    let part = to.with_file_name(format!(".quell-{process}-{number}.unfinished"));
    let result = fs::copy(from, &part).and_then(|_| fs::rename(&part, to));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Work on a file. Whatever goes wrong with one, others are waiting.
fn attempt<T>(work: impl FnOnce() -> Result<T, Trouble>) -> Result<T, Trouble> {
    let broken = |_| Err(Trouble::Reading(Failure::Unknown));
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(broken)
}

fn fail(file: &mut File, trouble: Trouble) {
    let message = match trouble {
        Trouble::Reading(failure) => failure.message(),
        Trouble::Writing(error) => unwritten(&error).into(),
        Trouble::Stopped => return,
    };
    file.state = FileState::Failed;
    file.error = Some(message);
}

/// The name for the clean version of a file, which is offered when it is saved.
fn clean_name(path: &Path) -> OsString {
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(" (clean).wav");
    name
}

/// Why a file could not be written.
fn unwritten(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
            "There is not enough space on the disk for the clean file."
        }
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            "Quell is not allowed to write there."
        }
        _ => "The clean file could not be written.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_file_can_have_a_name_as_long_as_the_disk_allows() {
        let folder = format!("quell-test-save-{}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        fs::create_dir_all(&folder).unwrap();
        let from = folder.join("clean.wav");
        fs::write(&from, "sound").unwrap();
        // Eighty characters in Chinese take 240 bytes, and most disks allow 255.
        let to = folder.join(format!("{}.wav", "\u{58F0}".repeat(80)));
        for _ in 0..2 {
            save(&from, &to).unwrap();
            assert_eq!(fs::read(&to).unwrap(), b"sound");
        }
        // Something in the way is no reason to leave a part of the file behind.
        let taken = folder.join("taken.wav");
        fs::create_dir(&taken).unwrap();
        assert!(save(&from, &taken).is_err());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 3);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_mistake_of_ours_is_the_end_of_one_file_only() {
        let result = attempt(|| -> Result<(), _> { panic!("something is wrong with it") });
        assert!(matches!(result, Err(Trouble::Reading(Failure::Unknown))));
    }
}
