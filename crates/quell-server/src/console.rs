//! Printing that survives a reader who has gone away.
//!
//! `println!` panics when the other end of a pipe is closed, as in
//! `quell info | head -1`, and a panic aborts this program. Someone who has
//! read enough is not an error: the program ends quietly, with success.
//!
//! `quell-cli` and `quell-server` each hold a copy of this file; keep them alike.

use std::error::Error;
use std::fmt::Arguments;
use std::io::{self, ErrorKind, Write};

/// `print!` that ends the program quietly when nobody reads any more.
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::console::standard_output(format_args!($($arg)*), false)
    };
}

/// `println!` that ends the program quietly when nobody reads any more.
macro_rules! outln {
    () => {
        $crate::console::standard_output(format_args!(""), true)
    };
    ($($arg:tt)*) => {
        $crate::console::standard_output(format_args!($($arg)*), true)
    };
}

/// `eprintln!` that carries on when nobody reads the diagnostics.
macro_rules! errln {
    ($($arg:tt)*) => {
        $crate::console::standard_error(format_args!($($arg)*))
    };
}

/// Writes to standard output, with a line end if `line` is set.
pub fn standard_output(text: Arguments<'_>, line: bool) {
    let written = {
        let mut out = io::stdout().lock();
        out.write_fmt(text)
            .and_then(|()| if line { out.write_all(b"\n") } else { Ok(()) })
    };
    match written {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::BrokenPipe => std::process::exit(0),
        Err(error) => {
            standard_error(format_args!(
                "{}: cannot write to standard output: {error}",
                env!("CARGO_BIN_NAME")
            ));
            std::process::exit(1);
        }
    }
}

/// Writes a line to standard error. A failure is ignored: there is nowhere
/// left to report it.
pub fn standard_error(text: Arguments<'_>) {
    let mut err = io::stderr().lock();
    let _ = err.write_fmt(text).and_then(|()| err.write_all(b"\n"));
}

/// The arguments of the program. One that is not text (a file name in an
/// old encoding, say) ends the program with `status` and a line that says
/// so; `std::env::args` would panic instead.
pub fn arguments(status: i32) -> Vec<String> {
    let mut arguments = Vec::new();
    for argument in std::env::args_os().skip(1) {
        match argument.into_string() {
            Ok(argument) => arguments.push(argument),
            Err(argument) => {
                standard_error(format_args!(
                    "{}: the argument {argument:?} is not valid UTF-8",
                    env!("CARGO_BIN_NAME")
                ));
                std::process::exit(status);
            }
        }
    }
    arguments
}

/// Whether `error` says that the reader of a pipe went away.
#[allow(dead_code)] // Not every program that shares this file has such errors.
pub fn is_closed_pipe(error: &(dyn Error + 'static)) -> bool {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(io) = error.downcast_ref::<io::Error>() {
            if io.kind() == ErrorKind::BrokenPipe {
                return true;
            }
        }
        next = error.source();
    }
    false
}
