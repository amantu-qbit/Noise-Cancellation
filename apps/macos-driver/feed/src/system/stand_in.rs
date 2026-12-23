//! Stands in for macOS on other systems, where there is no such microphone.

use crate::{Driver, Error, Render};
use std::path::Path;

pub fn loaded_driver() -> Option<Driver> {
    None
}

pub fn was_left_out() -> bool {
    false
}

pub fn is_in_use() -> bool {
    false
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
