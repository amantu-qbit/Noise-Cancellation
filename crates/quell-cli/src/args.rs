//! A very small command-line argument reader.

use std::collections::VecDeque;
use std::str::FromStr;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Arguments still to be consumed.
pub struct Args {
    items: VecDeque<String>,
}

impl Args {
    pub fn new(items: impl IntoIterator<Item = String>) -> Self {
        Self {
            items: items.into_iter().collect(),
        }
    }

    /// The next argument. `--name=value` is split, so the value is returned
    /// by the following call.
    pub fn next(&mut self) -> Option<String> {
        let item = self.items.pop_front()?;
        if item.starts_with("--") {
            if let Some((name, value)) = item.split_once('=') {
                self.items.push_front(value.to_string());
                return Some(name.to_string());
            }
        }
        Some(item)
    }

    /// The value that follows option `name`.
    pub fn value(&mut self, name: &str) -> Result<String> {
        self.items
            .pop_front()
            .ok_or_else(|| format!("option {name} needs a value").into())
    }

    /// The value that follows option `name`, parsed.
    pub fn parse<T: FromStr>(&mut self, name: &str) -> Result<T> {
        let raw = self.value(name)?;
        raw.parse()
            .map_err(|_| format!("invalid value '{raw}' for option {name}").into())
    }
}

/// Whether `arg` looks like an option rather than a file name. A lone `-`
/// means standard input or output.
pub fn is_option(arg: &str) -> bool {
    arg.starts_with('-') && arg != "-"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Args {
        Args::new(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn splits_equals_form() {
        let mut a = args(&["--rate=16000", "-o", "out.wav", "in.wav", "-"]);
        assert_eq!(a.next().as_deref(), Some("--rate"));
        assert_eq!(a.parse::<u32>("--rate").unwrap(), 16000);
        assert_eq!(a.next().as_deref(), Some("-o"));
        assert_eq!(a.value("-o").unwrap(), "out.wav");
        assert_eq!(a.next().as_deref(), Some("in.wav"));
        assert_eq!(a.next().as_deref(), Some("-"));
        assert_eq!(a.next(), None);
    }

    #[test]
    fn reports_missing_and_invalid_values() {
        let mut a = args(&["--rate"]);
        a.next();
        assert!(a.value("--rate").is_err());
        let mut a = args(&["--rate", "fast"]);
        a.next();
        assert!(a.parse::<u32>("--rate").is_err());
        assert!(is_option("--x") && is_option("-x") && !is_option("-") && !is_option("x"));
    }
}
