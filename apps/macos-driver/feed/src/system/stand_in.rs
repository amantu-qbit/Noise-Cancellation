//! Stands in for macOS on other systems, where there is no such microphone.

use crate::{Error, Render};
use std::path::Path;

/// A driver that Core Audio has loaded.
pub struct Driver {
    pub version: Option<String>,
}

pub fn loaded_driver() -> Option<Driver> {
    None
}

pub fn install(_bundle: &Path) -> Result<(), Error> {
    Err(Error::Unsupported)
}

pub fn remove() -> Result<(), Error> {
    Err(Error::Unsupported)
}

#[derive(Debug)]
pub enum Feed {}

impl Feed {
    pub fn open(_render: Render) -> Result<Self, Error> {
        Err(Error::Unsupported)
    }

    pub fn is_running(&self) -> bool {
        match *self {}
    }
}
