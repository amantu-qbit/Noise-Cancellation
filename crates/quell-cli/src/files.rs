//! Whether two names stand for the same file.

use crate::args::Result;
use std::fs;

/// Whether `a` and `b` are one file, however they are written and through
/// whatever links. Files that do not exist are not.
pub fn same(a: &str, b: &str) -> bool {
    if let (Ok(a), Ok(b)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        if a == b {
            return true;
        }
    }
    // Two names of one file (hard links) do not look alike. On Windows nothing in std tells.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (fs::metadata(a), fs::metadata(b)) {
            return a.dev() == b.dev() && a.ino() == b.ino();
        }
    }
    false
}

/// An error if writing to `output` would destroy one of the files that are
/// read. `-` is standard input or output and never a file.
pub fn spare(output: &str, inputs: &[(&str, &str)]) -> Result<()> {
    for (what, input) in inputs {
        if output != "-" && *input != "-" && same(output, input) {
            return Err(format!("the output '{output}' is the same file as the {what}").into());
        }
    }
    Ok(())
}
