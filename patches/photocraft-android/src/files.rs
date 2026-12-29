#![cfg(target_os = "android")]

//! The Android [`Files`] host service: 0.24.6 routes every native file dialog (File ▸ Open, Save
//! As, Export As, Place, script paths, dialog path rows) through `craft::host::Files`. The SAF
//! pickers cannot run inside the frame, so each pick is handed to a background thread — exactly
//! the request/answer shape the trait asks for — and the answer is taken on a later frame.
//!
//! Open picks copy the chosen documents into `<filesDir>/import` (the Java `SafBridge`) and
//! answer their real paths; the source `content://` URI is remembered so a later Save writes back
//! to the user's own file. Save picks choose the destination with `ACTION_CREATE_DOCUMENT`, answer
//! a scratch path in `<filesDir>/export` (the app encodes there) and publish the finished file to
//! the chosen URI through `Services::write` / [`Files::write`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use craft::host::{FileError, Files, PendingPick, PickId, PickKind, PickRequest, Picked, WriteIntent};

use crate::saf::{self, Sources};
use crate::services::Paths;

struct Inner {
    next: u64,
    answered: Vec<(PickId, Picked)>,
    pending: Vec<(PickId, PickRequest)>,
    last_folder: HashMap<String, PathBuf>,
}

#[derive(Clone)]
pub struct SafFiles {
    activity: usize,
    data: PathBuf,
    exports: PathBuf,
    sources: Sources,
    ctx: egui::Context,
    inner: Arc<Mutex<Inner>>,
}

impl SafFiles {
    pub fn new(activity: usize, paths: &Paths, sources: Sources, ctx: egui::Context) -> Self {
        Self {
            activity,
            data: paths.data.clone(),
            exports: paths.exports.clone(),
            sources,
            ctx,
            inner: Arc::new(Mutex::new(Inner {
                next: 0,
                answered: Vec::new(),
                pending: Vec::new(),
                last_folder: HashMap::new(),
            })),
        }
    }

    fn ticket(&self, request: &PickRequest) -> PickId {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let id = PickId(inner.next);
        inner.next += 1;
        inner.pending.push((id, request.clone()));
        id
    }

    fn answer(&self, id: PickId, picked: Picked) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.pending.retain(|(ticket, _)| *ticket != id);
            inner.answered.push((id, picked));
        }
        // The UI thread polls `take_answer` each frame; wake it.
        self.ctx.request_repaint();
    }

    fn remember_folder(&self, purpose: &str, path: &Path) {
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            self.inner.lock().unwrap_or_else(PoisonError::into_inner).last_folder.insert(purpose.to_owned(), dir.to_path_buf());
        }
    }

    /// A unique scratch path inside the export directory for a save/export name.
    fn export_path(&self, name: &str) -> PathBuf {
        let leaf = name.rsplit(['/', '\\']).next().filter(|leaf| !leaf.is_empty()).unwrap_or("PhotoCraft");
        let mut target = self.exports.join(leaf);
        if target.exists() {
            let (stem, suffix) = match leaf.rfind('.') {
                Some(dot) if dot > 0 => (&leaf[..dot], &leaf[dot..]),
                _ => (leaf, ""),
            };
            for n in 2.. {
                target = self.exports.join(format!("{stem} ({n}){suffix}"));
                if !target.exists() {
                    break;
                }
            }
        }
        target
    }
}

/// The name the save picker suggests and the scratch file carries: the requested file name with
/// the suggested extension added when it has none, its extension lowercased like Preferences ▸ File
/// Handling › Lowercase Extension (the default).
fn save_name(request: &PickRequest) -> String {
    let mut leaf = request
        .file_name
        .as_deref()
        .and_then(|n| n.rsplit(['/', '\\']).next())
        .filter(|n| !n.is_empty())
        .unwrap_or("PhotoCraft")
        .to_owned();
    let has_ext = Path::new(&leaf).extension().is_some();
    if !has_ext && let Some(ext) = request.suggested_extension.as_deref().filter(|ext| !ext.is_empty()) {
        leaf.push('.');
        leaf.push_str(ext);
    }
    if let Some(dot) = leaf.rfind('.')
        && dot > 0
    {
        let (stem, ext) = leaf.split_at(dot);
        leaf = format!("{stem}{}", ext.to_ascii_lowercase());
    }
    leaf
}

impl Files for SafFiles {
    fn pick(&self, request: PickRequest) -> PickId {
        let id = self.ticket(&request);
        match request.kind {
            PickKind::Folder => {
                // SAF tree picking is not bridged; the app's own export folder is the one writable
                // folder this build has, as the 0.15 shell answered for folder requests.
                self.remember_folder(&request.purpose, &self.exports);
                self.answer(id, Picked::Paths(vec![self.exports.clone()]));
            }
            PickKind::Open | PickKind::OpenMany => {
                let (activity, data, sources, this, single) =
                    (self.activity, self.data.clone(), self.sources.clone(), self.clone(), request.kind == PickKind::Open);
                let purpose = request.purpose;
                std::thread::spawn(move || {
                    let picked = saf::pick_media(activity, &data, std::time::Duration::from_secs(300));
                    let picked = if picked.is_empty() {
                        Picked::Cancelled
                    } else {
                        let mut files = Vec::with_capacity(picked.len());
                        for (local, uri) in picked {
                            sources.remember(&local, &uri);
                            files.push(PathBuf::from(local));
                        }
                        if single {
                            files.truncate(1);
                        }
                        if let Some(first) = files.first() {
                            this.remember_folder(&purpose, first);
                        }
                        log::info!("SAF: {} file(s) picked", files.len());
                        Picked::Paths(files)
                    };
                    this.answer(id, picked);
                });
            }
            PickKind::Save => {
                let (activity, data, sources, this) = (self.activity, self.data.clone(), self.sources.clone(), self.clone());
                let name = save_name(&request);
                let purpose = request.purpose;
                std::thread::spawn(move || {
                    let picked = match saf::pick_save_uri(activity, &data, &name, std::time::Duration::from_secs(300)) {
                        None => Picked::Cancelled,
                        Some(uri) => {
                            let local = this.export_path(&name);
                            let local_text = local.to_string_lossy().into_owned();
                            sources.remember(&local_text, &uri);
                            this.remember_folder(&purpose, &local);
                            log::info!("SAF: save destination {uri} → {local_text}");
                            Picked::Saved { path: local, file_type: None }
                        }
                    };
                    this.answer(id, picked);
                });
            }
        }
        id
    }

    fn save(&self, request: PickRequest, bytes: Vec<u8>) -> PickId {
        let id = self.ticket(&request);
        let (activity, data, sources, this) = (self.activity, self.data.clone(), self.sources.clone(), self.clone());
        let name = save_name(&request);
        std::thread::spawn(move || {
            let Some(uri) = saf::pick_save_uri(activity, &data, &name, std::time::Duration::from_secs(300)) else {
                this.answer(id, Picked::Cancelled);
                return;
            };
            let local = this.export_path(&name);
            let local_text = local.to_string_lossy().into_owned();
            let picked = match photocraft_format::atomic_write(&local, &bytes) {
                Ok(()) => {
                    if saf::publish_to(activity, &uri, &local_text) {
                        sources.remember(&local_text, &uri);
                        log::info!("SAF: wrote {} bytes to {uri}", bytes.len());
                        Picked::Saved { path: local, file_type: None }
                    } else {
                        Picked::Failed(format!("could not write to {uri}"))
                    }
                }
                Err(e) => Picked::Failed(e.to_string()),
            };
            this.answer(id, picked);
        });
        id
    }

    fn take_answer(&self, id: PickId) -> Option<Picked> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let at = inner.answered.iter().position(|(ticket, _)| *ticket == id)?;
        Some(inner.answered.remove(at).1)
    }

    fn forget(&self, id: PickId) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.pending.retain(|(ticket, _)| *ticket != id);
        inner.answered.retain(|(ticket, _)| *ticket != id);
    }

    fn pending_pick(&self) -> Option<PendingPick> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, request) = inner.pending.iter().min_by_key(|(id, _)| id.0)?;
        Some(PendingPick { request: request.clone(), sheet: false })
    }

    fn read(&self, path: &Path) -> Result<Vec<u8>, FileError> {
        std::fs::read(path).map_err(FileError::from)
    }

    fn write(&self, path: &Path, bytes: &[u8], _intent: WriteIntent) -> Result<bool, FileError> {
        photocraft_format::atomic_write(path, bytes).map_err(FileError::from)?;
        let text = path.to_string_lossy();
        if let Some(uri) = self.sources.source_of(&text) {
            if saf::publish_to(self.activity, &uri, &text) {
                log::info!("SAF: saved back to {uri}");
            } else {
                log::warn!("SAF: cannot write back to {uri}; the app's copy at {text} holds the work");
            }
        }
        Ok(false)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn last_folder(&self, purpose: &str) -> Option<PathBuf> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).last_folder.get(purpose).cloned()
    }

    fn can_pick(&self) -> bool {
        true
    }

    fn browser_saves(&self) -> bool {
        false
    }
}
