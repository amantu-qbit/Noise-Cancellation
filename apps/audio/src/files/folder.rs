//! A place for clean files until somebody saves them.

use std::fs::{self, DirBuilder, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// The file that is locked as long as somebody uses the folder.
const LOCK: &str = "in use";

/// A folder that is gone when this is dropped.
pub struct Folder {
    path: PathBuf,
    lock: Option<File>,
}

impl Folder {
    /// Make a new one in `base`.
    pub fn new(base: &Path) -> io::Result<Self> {
        let path = base.join(std::process::id().to_string());
        // Recordings are nobody else's business.
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(&path)?;
        let lock = File::create(path.join(LOCK))?;
        lock.lock()?;
        Ok(Self {
            path,
            lock: Some(lock),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.lock = None;
        remove(&self.path);
    }
}

/// Remove a folder with all that is in it. On Windows that may have to wait until nobody reads
/// there any more.
pub fn remove(path: &Path) {
    for _ in 0..20 {
        if fs::remove_dir_all(path).is_ok() || !path.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Where the folders are: on a disk, not in memory, since clean files may be large.
pub fn base() -> PathBuf {
    let from = |name| {
        std::env::var_os(name)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    };
    let cache = if cfg!(target_os = "windows") {
        from("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        from("HOME").map(|home| home.join("Library/Caches"))
    } else {
        from("XDG_CACHE_HOME").or_else(|| from("HOME").map(|home| home.join(".cache")))
    };
    cache
        .unwrap_or_else(std::env::temp_dir)
        .join("quell")
        .join("unsaved")
}

/// Remove what is left from a time when the app has ended without a chance to do so.
pub fn tidy(base: &Path) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        if entry.file_name() == *std::process::id().to_string() {
            continue;
        }
        let Ok(lock) = File::open(entry.path().join(LOCK)) else {
            continue;
        };
        if !matches!(lock.try_lock(), Err(TryLockError::WouldBlock)) {
            drop(lock);
            remove(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_that_nobody_uses_are_removed() {
        let base = std::env::temp_dir().join(format!("quell-test-folder-{}", std::process::id()));
        let folder = Folder::new(&base).unwrap();
        let used = folder.path().join("used.wav");
        fs::write(&used, "sound").unwrap();
        // Another one is in use by an app with another number.
        let other = base.join("1");
        fs::create_dir_all(&other).unwrap();
        let lock = File::create(other.join(LOCK)).unwrap();
        lock.lock().unwrap();
        let left = base.join("0");
        fs::create_dir_all(&left).unwrap();
        fs::write(left.join(LOCK), "").unwrap();
        fs::write(left.join("left.wav"), "sound").unwrap();
        tidy(&base);
        assert!(used.exists() && other.exists() && !left.exists());
        drop(lock);
        tidy(&base);
        assert!(used.exists() && !other.exists());
        let path = folder.path().to_owned();
        drop(folder);
        assert!(!path.exists());
        fs::remove_dir(&base).unwrap();
    }
}
