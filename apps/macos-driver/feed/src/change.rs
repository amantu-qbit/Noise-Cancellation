//! Changes in the folder of Core Audio's drivers. Only root may make them, so each is a script.
//!
//! What the scripts delete is written out in them. Nothing that they are given can lead them to
//! another place.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::{env, fs, io, process};

/// Puts the driver `$1` into its place.
///
/// Core Audio must never find half a driver. So it is made ready next to the folder, on the same
/// volume, and then moved. Nor are files overwritten: macOS remembers the signature of a file that
/// it has loaded, and refuses other contents in the same place. `ditto` leaves out the mark of a
/// download, which would keep macOS from loading the driver.
pub const INSTALL: &str = r#"
set -eu
umask 022
mkdir -p "/Library/Audio/Plug-Ins/HAL"
cd "/Library/Audio/Plug-Ins"
trap 'rm -rf "/Library/Audio/Plug-Ins/New Quell Microphone.driver"' EXIT
rm -rf "/Library/Audio/Plug-Ins/New Quell Microphone.driver"
ditto --norsrc --noextattr --noqtn --noacl "$1" "New Quell Microphone.driver"
chown -R root:wheel "New Quell Microphone.driver"
chmod -R u=rwX,go=rX "New Quell Microphone.driver"
codesign --verify --strict "New Quell Microphone.driver"
rm -rf "/Library/Audio/Plug-Ins/HAL/Quell Microphone.driver"
mv "New Quell Microphone.driver" "HAL/Quell Microphone.driver"
"#;

/// Takes the driver out of its place.
pub const REMOVE: &str = r#"
set -eu
rm -rf "/Library/Audio/Plug-Ins/HAL/Quell Microphone.driver"
"#;

/// Follows each of the scripts. Core Audio looks for drivers only when its server starts, and
/// launchd starts it again as soon as it has ended. Where macOS does not allow this, a restart of
/// the Mac has to do, so it is not an error. The pause lets the old server end, or it might be
/// taken for the new one.
const RELOAD: &str = "
killall coreaudiod || exit 0
sleep 1
";

/// The words of the command that runs `script` with `arguments`. It does not matter who runs it:
/// the script gets nothing from its environment but `path`.
pub fn command(path: &str, script: &str, arguments: &[&OsStr]) -> Vec<OsString> {
    let script = script.to_owned() + RELOAD;
    let words = [
        "/usr/bin/env",
        "-i",
        path,
        "/bin/sh",
        "-c",
        &script,
        "quell",
    ];
    words
        .iter()
        .map(OsString::from)
        .chain(arguments.iter().map(OsString::from))
        .collect()
}

/// A copy of the driver for root to take, as long as it is needed.
///
/// Where the app itself lies, root cannot always read: macOS guards the folder for downloads even
/// from root, and a home on a server may be closed to it.
#[derive(Debug)]
pub struct Copy(PathBuf);

impl Copy {
    pub fn new(bundle: &Path) -> io::Result<Self> {
        let folder = env::temp_dir().join(format!("quell-microphone-{}", process::id()));
        if folder.exists() {
            // Left behind by a process that had the same number.
            fs::remove_dir_all(&folder)?;
        }
        let copy = Self(folder);
        copy_folder(bundle, &copy.0)?;
        Ok(copy)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        // What stays behind is small, and macOS empties the folder for temporary files.
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BUNDLE, FOLDER};
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Output};

    /// A name that is asking for trouble.
    const NAME: &str = "Quell's \"$(touch x)\" `touch y` \\Mic.driver";

    /// The programs of macOS that are not on every system, as far as the scripts need them. Some
    /// write down that they were called.
    const PROGRAMS: [(&str, &str); 4] = [
        (
            "ditto",
            r#"while [ "${1#--}" != "$1" ]; do shift; done; cp -R "$1" "$2""#,
        ),
        ("chown", r#"echo "chown $1 $2" >> "$LOG""#),
        (
            "codesign",
            r#"for file; do :; done; ! grep -q broken "$file/Contents/Info.plist""#,
        ),
        ("killall", r#"echo "killall $1" >> "$LOG""#),
    ];

    /// A folder that stands for `/Library/Audio/Plug-Ins`, with the programs of macOS next to it.
    struct Mac(PathBuf);

    impl Mac {
        fn new(name: &str) -> Self {
            let mac = Self(env::temp_dir().join(format!("quell-feed-{name}-{}", process::id())));
            fs::create_dir_all(mac.0.join("bin")).expect("a folder");
            fs::create_dir_all(mac.0.join("Plug-Ins")).expect("a folder");
            for (name, script) in PROGRAMS {
                let log = mac.0.join("log");
                mac.program(name, &format!("LOG=\"{}\"\n{script}", log.display()));
            }
            mac
        }

        fn program(&self, name: &str, script: &str) {
            let path = self.0.join("bin").join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("a program");
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("a mode");
        }

        /// The place of the driver.
        fn driver(&self) -> PathBuf {
            self.0.join("Plug-Ins/HAL").join(BUNDLE)
        }

        fn contents(&self) -> String {
            fs::read_to_string(self.driver().join("Contents/Info.plist")).unwrap_or_default()
        }

        fn log(&self) -> String {
            fs::read_to_string(self.0.join("log")).unwrap_or_default()
        }

        fn run(&self, script: &str, arguments: &[&OsStr]) -> Output {
            let path = format!("PATH={}:/usr/bin:/bin", self.0.join("bin").display());
            let folder = self.0.join("Plug-Ins").display().to_string();
            let script = script.replace("/Library/Audio/Plug-Ins", &folder);
            let command = command(&path, &script, arguments);
            Command::new(&command[0])
                .args(&command[1..])
                .output()
                .expect("env runs")
        }

        fn bundle(&self, contents: &str) -> PathBuf {
            let bundle = self.0.join(NAME);
            fs::create_dir_all(bundle.join("Contents/MacOS")).expect("a folder");
            fs::write(bundle.join("Contents/Info.plist"), contents).expect("a file");
            let program = bundle.join("Contents/MacOS/QuellMicrophone");
            fs::write(&program, "").expect("a file");
            fs::set_permissions(program, fs::Permissions::from_mode(0o700)).expect("a mode");
            bundle
        }

        fn install(&self, contents: &str) -> Output {
            self.run(INSTALL, &[self.bundle(contents).as_os_str()])
        }
    }

    impl Drop for Mac {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn count(folder: &Path) -> usize {
        fs::read_dir(folder).expect("a folder").count()
    }

    #[test]
    fn a_driver_is_installed_replaced_and_removed() {
        let mac = Mac::new("change");
        for version in ["one", "two"] {
            let output = mac.install(version);
            assert!(output.status.success(), "{output:?}");
            assert_eq!(mac.contents(), version);
        }
        let mode = |path: &str| {
            let metadata = fs::metadata(mac.driver().join(path)).expect("a file");
            metadata.permissions().mode() & 0o777
        };
        assert_eq!(mode(""), 0o755);
        assert_eq!(mode("Contents/Info.plist"), 0o644);
        assert_eq!(mode("Contents/MacOS/QuellMicrophone"), 0o755);
        assert_eq!(
            mac.log()
                .matches("chown -R root:wheel\nkillall coreaudiod\n")
                .count(),
            2
        );

        // Nothing is left next to the folder, and other drivers stay where they are.
        assert_eq!(count(&mac.0.join("Plug-Ins")), 1);
        let other = mac.driver().with_file_name("Other.driver");
        fs::create_dir(&other).expect("a folder");
        let output = mac.run(REMOVE, &[]);
        assert!(output.status.success(), "{output:?}");
        assert!(!mac.driver().exists() && other.exists());
        assert_eq!(mac.log().matches("killall").count(), 3);
    }

    #[test]
    fn a_damaged_driver_does_not_replace_a_good_one() {
        let mac = Mac::new("damage");
        assert!(mac.install("good").status.success());
        assert!(!mac.install("broken").status.success());
        assert_eq!(mac.contents(), "good");
        assert_eq!(count(&mac.0.join("Plug-Ins")), 1);
        // Nor does it interrupt the sound for nothing.
        assert_eq!(mac.log().matches("killall").count(), 1);
    }

    #[test]
    fn a_core_audio_that_cannot_be_restarted_is_no_error() {
        let mac = Mac::new("restart");
        mac.program("killall", "echo 'Operation not permitted' >&2\nexit 1");
        assert!(mac.install("good").status.success());
        assert_eq!(mac.contents(), "good");
    }

    #[test]
    fn a_copy_is_there_as_long_as_it_is_needed() {
        let mac = Mac::new("copy");
        let copy = Copy::new(&mac.bundle("good")).expect("a copy");
        let path = copy.path().to_owned();
        let contents = fs::read_to_string(path.join("Contents/Info.plist"));
        assert_eq!(contents.expect("a file"), "good");
        assert!(path.join("Contents/MacOS/QuellMicrophone").exists());
        drop(copy);
        assert!(!path.exists());
        assert!(Copy::new(Path::new("/nowhere")).is_err() && !path.exists());
    }

    #[test]
    fn the_scripts_and_the_app_mean_the_same_place() {
        let place = format!("rm -rf \"{FOLDER}/{BUNDLE}\"\n");
        for script in [INSTALL, REMOVE] {
            assert_eq!(script.matches(&place).count(), 1);
        }
    }
}
