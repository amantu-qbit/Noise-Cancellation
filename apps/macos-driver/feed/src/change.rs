//! Changes in the folder of Core Audio's drivers. Only root may make them, so each is a script.
//!
//! What the scripts delete is written out in them. Nothing that they are given can lead them to
//! another place.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io, process};

/// `digest <bundle>` writes one number that changes with whatever is in the bundle. Links and the
/// like, of which a driver has none, count as well.
const DIGEST: &str = r#"
digest() {
    cd "$1" && {
        find . -type f -exec shasum -a 256 {} +
        find . ! -type f ! -type d
    } | LC_ALL=C sort | shasum -a 256
}
"#;

/// Puts the driver `$1` into its place, if its [`digest`] is `$2`.
///
/// While the person types the password, the driver waits in a folder where other programs can
/// write. The digest was taken before, from the driver inside the app. Without it, any of them
/// could have its own code installed with that password: `codesign` only tells that the files
/// belong together.
///
/// Core Audio must never find half a driver. So it is made ready next to the folder, on the same
/// volume, and then moved. Nor are files overwritten: macOS remembers the signature of a file that
/// it has loaded, and refuses other contents in the same place. `ditto` leaves out the mark of a
/// download, which would keep macOS from loading the driver. It also keeps the time of the folder,
/// which `touch` sets to now, for this is how we know later whether the Mac was restarted since.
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
if [ "$(digest "New Quell Microphone.driver")" != "$2" ]; then
    echo "another program has changed the driver" >&2
    exit 1
fi
codesign --verify --strict "New Quell Microphone.driver"
touch "New Quell Microphone.driver"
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
/// the Mac has to do, so it is not an error. Some servers do not end when they are asked to, which
/// others have seen on macOS 26. Those have to, after three seconds.
const RELOAD: &str = "
server=$(pgrep -x coreaudiod) || exit 0
has_ended() {
    tries=0
    while kill -0 $server 2>/dev/null; do
        [ $tries -lt 30 ] || return 1
        tries=$((tries + 1))
        sleep 0.1
    done
}
kill $server || exit 0
has_ended || { kill -9 $server; has_ended; } || true
";

/// The words of the command that runs `script` with `arguments`. It does not matter who runs it:
/// the script gets nothing from its environment but `path`.
pub fn command(path: &str, script: &str, arguments: &[&OsStr]) -> Vec<OsString> {
    let script = [DIGEST, script, RELOAD].concat();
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

/// The digest of a driver, as [`INSTALL`] wants to have it.
pub fn digest(path: &str, bundle: &Path) -> io::Result<String> {
    let script = [DIGEST, r#"digest "$1""#].concat();
    let output = Command::new("/usr/bin/env")
        .args(["-i", path, "/bin/sh", "-c", &script, "quell"])
        .arg(bundle)
        .output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned())
    } else {
        let message = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(message.trim_end()))
    }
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
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::os::unix::process::ExitStatusExt;
    use std::process::Output;
    use std::thread;
    use std::time::{Duration, SystemTime};

    /// A name that is asking for trouble.
    const NAME: &str = "Quell's \"$(touch x)\" `touch y` \\Mic.driver";

    /// The programs of macOS that are not on every system, as far as the scripts need them. Some
    /// write down that they were called.
    const PROGRAMS: [(&str, &str); 4] = [
        (
            "ditto",
            r#"while [ "${1#--}" != "$1" ]; do shift; done; cp -Rp "$1" "$2""#,
        ),
        ("chown", r#"echo "chown $1 $2" >> "$LOG""#),
        (
            "codesign",
            r#"for file; do :; done; ! grep -q broken "$file/Contents/Info.plist""#,
        ),
        ("pgrep", r#"echo "pgrep $*" >> "$LOG"; exit 1"#),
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

        fn path(&self) -> String {
            format!("PATH={}:/usr/bin:/bin", self.0.join("bin").display())
        }

        fn run(&self, script: &str, arguments: &[&OsStr]) -> Output {
            let folder = self.0.join("Plug-Ins").display().to_string();
            let script = script.replace("/Library/Audio/Plug-Ins", &folder);
            let command = command(&self.path(), &script, arguments);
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
            self.install_after(contents, |_| ())
        }

        /// Installs a driver, with which something happens as soon as the app has looked at it.
        fn install_after(&self, contents: &str, event: impl FnOnce(&Path)) -> Output {
            let bundle = self.bundle(contents);
            let digest = digest(&self.path(), &bundle).expect("a digest");
            event(&bundle);
            self.run(INSTALL, &[bundle.as_os_str(), OsStr::new(&digest)])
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
                .matches("chown -R root:wheel\npgrep -x coreaudiod\n")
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
        assert_eq!(mac.log().matches("pgrep").count(), 3);
    }

    #[test]
    fn a_driver_that_somebody_has_changed_is_refused() {
        let mac = Mac::new("attack");
        let is_refused = |event: fn(&Path)| {
            let output = mac.install_after("good", event);
            let message = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success() && !mac.driver().exists());
            assert_eq!(message, "another program has changed the driver\n");
            fs::remove_dir_all(mac.0.join(NAME)).expect("the bundle goes");
        };
        is_refused(|bundle| {
            fs::write(bundle.join("Contents/MacOS/QuellMicrophone"), "bad").unwrap()
        });
        // The name of a file counts as well as what is in it, however odd it is.
        is_refused(|bundle| fs::write(bundle.join("Contents/ \n"), "").unwrap());
        is_refused(|bundle| symlink("/etc", bundle.join("Contents/Resources")).unwrap());
        is_refused(|bundle| {
            let program = bundle.join("Contents/MacOS/QuellMicrophone");
            fs::rename(&program, bundle.with_file_name("same")).unwrap();
            symlink(bundle.with_file_name("same"), program).unwrap();
        });
        // It does not interrupt the sound for that.
        assert_eq!(mac.log().matches("pgrep").count(), 0);
        assert!(mac.install("good").status.success());
        assert!(digest(&mac.path(), Path::new("/nowhere")).is_err());
    }

    #[test]
    fn a_driver_has_the_time_of_its_installation() {
        let mac = Mac::new("time");
        let old = SystemTime::now() - Duration::from_secs(86_400);
        let output = mac.install_after("good", |bundle| {
            let folder = fs::File::open(bundle).expect("a folder");
            folder.set_modified(old).expect("a time");
        });
        assert!(output.status.success(), "{output:?}");
        let time = fs::metadata(mac.driver()).and_then(|metadata| metadata.modified());
        assert!(time.expect("a time") > old + Duration::from_secs(80_000));
    }

    #[test]
    fn a_server_that_does_not_listen_has_to_end_too() {
        let mac = Mac::new("server");
        for (manner, signal) in [("", 15), ("trap '' TERM;", 9)] {
            let script = format!("{manner} while :; do sleep 0.05; done");
            let mut server = Command::new("/bin/sh")
                .args(["-c", &script])
                .spawn()
                .expect("a process");
            mac.program("pgrep", &format!("echo {}", server.id()));
            thread::sleep(Duration::from_millis(200));
            // As launchd does it, or the server would remain as a shadow.
            let launchd = thread::spawn(move || server.wait().expect("it ends"));
            let output = mac.install("good");
            assert!(output.status.success(), "{output:?}");
            assert_eq!(launchd.join().expect("no panic").signal(), Some(signal));
        }
    }

    #[test]
    fn a_damaged_driver_does_not_replace_a_good_one() {
        let mac = Mac::new("damage");
        assert!(mac.install("good").status.success());
        assert!(!mac.install("broken").status.success());
        assert_eq!(mac.contents(), "good");
        assert_eq!(count(&mac.0.join("Plug-Ins")), 1);
        // Nor does it interrupt the sound for nothing.
        assert_eq!(mac.log().matches("pgrep").count(), 1);
    }

    #[test]
    fn a_core_audio_that_cannot_be_restarted_is_no_error() {
        let mac = Mac::new("restart");
        // There is no process with this number.
        mac.program("pgrep", "echo 99999999");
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
