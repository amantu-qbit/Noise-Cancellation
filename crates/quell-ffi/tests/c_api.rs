//! Builds a C program against `include/quell.h` and the static library, and
//! runs it: the header, the exported symbols and the linking instructions
//! all have to be right for that to work.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// The static library that Cargo built along with this test. Where it lies
/// depends on the version of Cargo: next to the test, one directory up, or in
/// a directory of its own among those of this package.
fn static_library() -> Option<PathBuf> {
    let exe = std::env::current_exe().expect("the test knows its own path");
    let mut found: Vec<PathBuf> = Vec::new();
    for above in exe.ancestors().skip(1).take(4) {
        let near = std::fs::read_dir(above).into_iter().flatten().flatten();
        let places = near.flat_map(|entry| [entry.path(), entry.path().join("out")]);
        for place in places.chain([above.to_path_buf()]) {
            found.push(place.join("libquell_ffi.a"));
        }
    }
    found.retain(|path| path.exists());
    found.sort_by_key(|path| path.metadata().and_then(|m| m.modified()).ok());
    found.pop()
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
    let library = static_library().expect("Cargo built the static library");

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
        // What the Rust standard library needs.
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
