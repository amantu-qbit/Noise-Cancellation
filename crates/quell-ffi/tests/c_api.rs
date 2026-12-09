//! Builds a C program against `include/quell.h` and the static library, and
//! runs it: the header, the exported symbols and the linking instructions
//! all have to be right for that to work.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Command;

/// The static library Cargo built for this package. `cargo test` leaves it
/// next to the test binary, in `<profile>/deps`; `cargo build` also puts a
/// copy one directory up.
fn static_library() -> PathBuf {
    let exe = std::env::current_exe().expect("the test knows its own path");
    let deps = exe.parent().expect("the test binary is in a directory");
    let name = "libquell_ffi.a";
    let beside = deps.join(name);
    if beside.exists() {
        return beside;
    }
    deps.parent().unwrap_or(deps).join(name)
}

fn compiler() -> Option<String> {
    let candidates = [
        std::env::var("CC").ok(),
        Some("cc".into()),
        Some("gcc".into()),
    ];
    candidates.into_iter().flatten().find(|cc| {
        Command::new(cc)
            .arg("--version")
            .output()
            .is_ok_and(|out| out.status.success())
    })
}

#[test]
fn a_c_program_links_and_runs() {
    let Some(cc) = compiler() else {
        eprintln!("no C compiler found; the C interface was not exercised from C");
        return;
    };
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let library = static_library();
    assert!(library.exists(), "{} was not built", library.display());

    let out_dir = std::env::temp_dir().join(format!("quell-ffi-test-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    let program = out_dir.join("smoke");
    let build = Command::new(&cc)
        .args([
            "-std=c99",
            "-pedantic",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-O1",
        ])
        .arg("-I")
        .arg(package.join("include"))
        .arg(package.join("tests/smoke.c"))
        .arg("-o")
        .arg(&program)
        .arg(&library)
        // What the Rust standard library needs on Linux.
        .args(["-lpthread", "-ldl", "-lm"])
        .output()
        .expect("the compiler starts");
    assert!(
        build.status.success(),
        "compiling failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run = Command::new(&program).output().expect("the program starts");
    let _ = std::fs::remove_dir_all(&out_dir);
    assert!(
        run.status.success(),
        "the program failed: {}\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "ok");
}
