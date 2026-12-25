//! `rfd` for the Android builds of the Craft apps.
//!
//! rfd 0.17 has no Android backend: its `FileDialog`/`AsyncFileDialog` impls exist only for macOS,
//! Windows, Linux and the BSDs, so `cargo ndk` fails inside rfd itself. This crate keeps the
//! dependency graph compiling by providing the same public surface as rfd 0.17.2, with every
//! dialog answering "cancelled" immediately. File picking on Android is the Storage Access
//! Framework's job (or simply not wired yet in these first ports).

use std::future::{ready, Future};
use std::path::{Path, PathBuf};

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

#[derive(Debug, Clone, Default)]
pub struct FileHandle {
    path: PathBuf,
}

impl FileHandle {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileDialog {
    _private: (),
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_filter(self, _name: impl Into<String>, _extensions: &[impl ToString]) -> Self {
        self
    }

    pub fn set_directory<P: AsRef<Path>>(self, _path: P) -> Self {
        self
    }

    pub fn set_file_name(self, _file_name: impl Into<String>) -> Self {
        self
    }

    pub fn set_title(self, _title: impl Into<String>) -> Self {
        self
    }

    pub fn set_parent<W: HasWindowHandle + HasDisplayHandle + ?Sized>(self, _parent: &W) -> Self {
        self
    }

    pub fn set_can_create_directories(self, _can: bool) -> Self {
        self
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        None
    }

    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        None
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        None
    }

    pub fn pick_folders(self) -> Option<Vec<PathBuf>> {
        None
    }

    pub fn pick_file_or_folder(self) -> Option<PathBuf> {
        None
    }

    pub fn pick_files_or_folders(self) -> Option<Vec<PathBuf>> {
        None
    }

    pub fn save_file(self) -> Option<PathBuf> {
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct AsyncFileDialog {
    _private: (),
}

impl AsyncFileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_filter(self, _name: impl Into<String>, _extensions: &[impl ToString]) -> Self {
        self
    }

    pub fn set_directory<P: AsRef<Path>>(self, _path: P) -> Self {
        self
    }

    pub fn set_file_name(self, _file_name: impl Into<String>) -> Self {
        self
    }

    pub fn set_title(self, _title: impl Into<String>) -> Self {
        self
    }

    pub fn set_parent<W: HasWindowHandle + HasDisplayHandle + ?Sized>(self, _parent: &W) -> Self {
        self
    }

    pub fn set_can_create_directories(self, _can: bool) -> Self {
        self
    }

    pub fn pick_file(self) -> impl Future<Output = Option<FileHandle>> {
        ready(None)
    }

    pub fn pick_files(self) -> impl Future<Output = Option<Vec<FileHandle>>> {
        ready(None)
    }

    pub fn pick_folder(self) -> impl Future<Output = Option<FileHandle>> {
        ready(None)
    }

    pub fn pick_folders(self) -> impl Future<Output = Option<Vec<FileHandle>>> {
        ready(None)
    }

    pub fn pick_file_or_folder(self) -> impl Future<Output = Option<FileHandle>> {
        ready(None)
    }

    pub fn pick_files_or_folders(self) -> impl Future<Output = Option<Vec<FileHandle>>> {
        ready(None)
    }

    pub fn save_file(self) -> impl Future<Output = Option<FileHandle>> {
        ready(None)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub enum MessageLevel {
    #[default]
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Default)]
pub enum MessageButtons {
    #[default]
    Ok,
    OkCancel,
    YesNo,
    YesNoCancel,
    OkCustom(String),
    OkCancelCustom(String, String),
    YesNoCancelCustom(String, String, String),
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum MessageDialogResult {
    Yes,
    No,
    Ok,
    #[default]
    Cancel,
    Custom(String),
}

#[derive(Debug, Clone, Default)]
pub struct MessageDialog {
    _private: (),
}

impl MessageDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_level(self, _level: MessageLevel) -> Self {
        self
    }

    pub fn set_title(self, _text: impl Into<String>) -> Self {
        self
    }

    pub fn set_description(self, _text: impl Into<String>) -> Self {
        self
    }

    pub fn set_buttons(self, _btn: MessageButtons) -> Self {
        self
    }

    pub fn set_parent<W: HasWindowHandle + HasDisplayHandle + ?Sized>(self, _parent: &W) -> Self {
        self
    }

    pub fn show(self) -> MessageDialogResult {
        MessageDialogResult::Cancel
    }
}

#[derive(Debug, Clone, Default)]
pub struct AsyncMessageDialog {
    _private: (),
}

impl AsyncMessageDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_level(self, _level: MessageLevel) -> Self {
        self
    }

    pub fn set_title(self, _text: impl Into<String>) -> Self {
        self
    }

    pub fn set_description(self, _text: impl Into<String>) -> Self {
        self
    }

    pub fn set_buttons(self, _btn: MessageButtons) -> Self {
        self
    }

    pub fn set_parent<W: HasWindowHandle + HasDisplayHandle + ?Sized>(self, _parent: &W) -> Self {
        self
    }

    pub fn show(self) -> impl Future<Output = MessageDialogResult> {
        ready(MessageDialogResult::Cancel)
    }
}
