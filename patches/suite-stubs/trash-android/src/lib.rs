//! `trash` for the Android build.
//!
//! The real trash 5.4 has backends for Windows, macOS and freedesktop systems only; on
//! `target_os = "android"` its `platform` module does not exist and the crate fails to compile
//! (pulled in by `craft-platform`'s `trash` feature).
//!
//! There is no system trash on Android. The port keeps craft-platform's contract: the file is
//! never deleted for good, and the caller gets the error saying the platform has no trash.

use std::fmt;
use std::path::Path;

#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Never deletes: Android has no system trash.
pub fn delete<T: AsRef<Path>>(_path: T) -> Result<(), Error> {
    Err(Error("this platform has no trash".to_owned()))
}
