#![cfg(target_os = "android")]

//! The host seams PhotoCraft asks its app shell for: the [`Services`] struct the desktop app fills
//! with `rfd`, `arboard`, `open` and its config directory, filled here with Android equivalents.
//!
//! | Desktop (`apps/photocraft/src/services.rs`) | Android (this module) |
//! |---|---|
//! | `file_dialog` / `Files` | the SAF pickers in [`crate::files`] (`craft::host::Files`), plus [`saf`] for the JNI bridge |
//! | `photocraft_io::import` / `export` | the same calls (the engine's own decode/encode path) |
//! | config dir from `app_dirs` | `AndroidApp::internal_data_path()` |
//! | `write_atomic` | `photocraft_format::atomic_write`, plus a write-back to the SAF source when the document has one |
//! | `arboard` clipboard | not wired (no Android backend in the desktop crate; the session clipboard still works) |
//! | `open::that` | not wired (`ctx.open_url` covers the About links) |
//!
//! Nothing else changes: the codecs, the document model and the recovery store are the desktop
//! ones, so an Android build imports and exports exactly what the desktop build does.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use photocraft_ui_egui::{OsEvent, Recoverable, Services};

use crate::files::SafFiles;
use crate::saf::{self, Sources};

/// Where everything the app persists lives, all under `AndroidApp::internal_data_path()` (the
/// activity's `filesDir`): app-private, backed up like any other app data, never on shared storage.
#[derive(Clone)]
pub struct Paths {
    /// The activity's `filesDir`; the Java bridge writes `import-manifest.txt` here.
    pub data: PathBuf,
    /// Files the SAF picker copied out of the user's storage; the documents the app opens.
    pub imports: PathBuf,
    /// Scratch space for saves and exports: a save writes here first, and the file is published to
    /// the destination the user chose (`ACTION_CREATE_DOCUMENT`) once it is complete.
    pub exports: PathBuf,
}

impl Paths {
    /// `<data>/{import,export}` plus the app's config directory, created if missing.
    pub fn resolve(data: PathBuf) -> Paths {
        let paths = Paths { imports: data.join("import"), exports: data.join("export"), data };
        for dir in [&paths.imports, &paths.exports] {
            if let Err(e) = std::fs::create_dir_all(dir) {
                log::warn!("photocraft-android: cannot create {}: {e}", dir.display());
            }
        }
        paths
    }

    /// Preferences, saved layouts and the preset store (the desktop app's config directory).
    pub fn config(&self) -> PathBuf {
        self.data.join("config")
    }

    /// Crash-recovery autosaves (Preferences ▸ File Handling).
    pub fn recovery(&self) -> PathBuf {
        self.data.join("Recovery")
    }
}

/// The Java activity object and the SAF state a picker needs.
#[derive(Clone)]
pub struct Saf {
    /// `AndroidApp::activity_as_ptr()` — the Java activity (not the Application: only the activity
    /// can start a document picker for a result).
    pub activity: usize,
    /// Import path → the `content://` URI it came from (File ▸ Save writes back there).
    pub sources: Sources,
    /// A clone of the egui context: a background picker wakes the UI so its result is drained.
    pub ctx: egui::Context,
}

/// Files a background picker delivered, waiting for the app's next frame.
///
/// PhotoCraft's file services are synchronous (`pick_open_paths` answers "which files?" inside the
/// frame), and a picker cannot be answered synchronously without freezing the UI thread, so the
/// hook starts a background task and answers "nothing". The picked paths arrive here a moment
/// later and are handed to the app through its own `os_events` service — `OsEvent::Open` is exactly
/// what the desktop shell delivers for a Finder double-click or an "Open With", so the app runs its
/// normal `open_paths` path (name, remembered path, Open Recent, warnings).
#[derive(Clone, Default)]
pub struct Incoming(Arc<Mutex<Vec<String>>>);

impl Incoming {
    /// Queue picked paths for the app's next frame.
    pub fn push(&self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        self.0.lock().unwrap_or_else(PoisonError::into_inner).extend(paths);
    }

    /// Everything queued since the last frame.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The `os_events` service: the picked files as an open request.
    pub fn events(&self) -> Vec<OsEvent> {
        let paths = self.take();
        if paths.is_empty() { Vec::new() } else { vec![OsEvent::Open(paths)] }
    }
}

/// Run `f`; a panic inside it becomes an `Err` naming `what`.
///
/// PhotoCraft's `AGENTS.md` puts the last-resort guard in the app shell: a panic that escapes the
/// codecs must not take the process (and the user's open documents) with it. This is the same
/// guard the desktop shell wraps Open/Export in.
fn guard<T>(what: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(format!("{what} failed with an internal error (logged); your open documents are unchanged")))
}

/// Crash recovery: background incremental `.pcraft` autosaves into `dir` (`None`: no data
/// directory, so autosaves fail and nothing is recovered). Recovered documents keep their entries
/// until a newer autosave replaces them or they are saved or closed — the desktop behaviour.
fn recovery_services(dir: Option<PathBuf>) -> Services {
    type Shared = Rc<RefCell<Option<photocraft_format::RecoveryStore>>>;
    let store: Shared = Rc::new(RefCell::new(dir.map(photocraft_format::RecoveryStore::new)));

    fn with_store<R>(store: &Shared, f: impl FnOnce(&mut photocraft_format::RecoveryStore) -> R) -> Result<R, String> {
        let mut slot = store.try_borrow_mut().map_err(|_| "crash recovery is busy".to_string())?;
        Ok(f(slot.as_mut().ok_or("no data directory")?))
    }

    let (s1, s2, s3, s4) = (store.clone(), store.clone(), store.clone(), store.clone());
    Services {
        autosave: Some(Box::new(move |doc: &Arc<photocraft_doc::Document>, revision: u64, path: Option<&str>| {
            with_store(&s1, |s| s.autosave(doc, revision, path.map(str::to_string)))
        })),
        discard_autosave: Some(Box::new(move |id: u64| {
            let _ = with_store(&s2, |s| s.discard(id));
        })),
        recover: Some(Box::new(move || {
            let found = with_store(&s3, |s| s.recover()).unwrap_or_default();
            found
                .into_iter()
                .map(|(e, doc)| {
                    let key = e.info.key.clone();
                    let name = e.info.document_name.clone();
                    let path = e.info.original_path.clone();
                    Recoverable { key, name, path, load: Box::new(move || Ok(doc)) }
                })
                .collect()
        })),
        adopt_autosave: Some(Box::new(move |id: u64, key: &str| {
            let _ = with_store(&s4, |s| s.adopt(id, key));
        })),
        ..Default::default()
    }
}

/// Every seam the desktop shell fills, filled for Android.
pub fn services(paths: &Paths, saf: &Saf, incoming: &Incoming) -> Services {
    let config = paths.config();
    if let Err(e) = std::fs::create_dir_all(&config) {
        log::warn!("photocraft-android: cannot create {}: {e}", config.display());
    }
    // 0.24 moved preferences into the craft settings store (`Services::settings`); open it in the
    // app's private config directory so preferences, layout and theme persist across launches.
    let settings = Some(craft::settings::SettingsStore::open_with(photocraft_engine::prefs::store_options(Some(config.as_path()))));

    // Every document write goes through here: crash-safe (temp file + fsync + rename), and a
    // document the user opened from their own storage is written back to it as well.
    let write = {
        let saf = saf.clone();
        Box::new(move |path: &str, bytes: &[u8]| -> Result<(), String> {
            photocraft_format::atomic_write(Path::new(path), bytes).map_err(|e| format!("{path}: {e}"))?;
            if let Some(uri) = saf.sources.source_of(path) {
                let (activity, local) = (saf.activity, path.to_owned());
                std::thread::spawn(move || {
                    if saf::publish_to(activity, &uri, &local) {
                        log::info!("SAF: saved back to {uri}");
                    } else {
                        log::warn!("SAF: cannot write back to {uri}; the app's copy at {local} holds the work");
                    }
                });
            }
            Ok(())
        }) as photocraft_ui_egui::WriteFn
    };

    let os_events = {
        let incoming = incoming.clone();
        Box::new(move || incoming.events()) as photocraft_ui_egui::OsEventsFn
    };

    let append_text = {
        Box::new(move |path: &str, text: &str| -> Result<(), String> {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| format!("{path}: {e}"))?;
            file.write_all(text.as_bytes()).map_err(|e| format!("{path}: {e}"))
        }) as photocraft_ui_egui::AppendTextFn
    };

    let files = SafFiles::new(saf.activity, paths, saf.sources.clone(), saf.ctx.clone());
    Services {
        // The engine's own importer and exporter: the desktop, the CLI, the web build and Android
        // all decode and encode through `photocraft_io`.
        import: Some(Box::new(|name: &str, bytes: &[u8], options: &photocraft_io::ImportOptions| {
            // Use the per-call import options (RAW defaults, SVG group depth, …) so Android imports
            // exactly what the desktop does.
            guard("Open", || photocraft_io::import_with_options(name, bytes, options).map(|r| (r.document, r.warnings)).map_err(|e| e.to_string()))
        })),
        export: Some(Box::new(|doc: &photocraft_doc::Document, path: &str, settings: &photocraft_ui_egui::ExportSettings| {
            // The shared settings → IO options mapping (JPEG chroma, ICC, metadata, TIFF/DDS/TGA…),
            // identical to the desktop shell's `export_options`.
            let opts = settings.io_options();
            guard("Export", || photocraft_io::export(doc, path, &opts).map(|r| (r.bytes, r.warnings)).map_err(|e| e.to_string()))
        })),
        // Native file dialogs (File ▸ Open/Save As/Export As, Place, dialog path rows): the SAF
        // pickers behind `craft::host::Files`.
        files: Some(Arc::new(files)),
        settings,
        write: Some(write),
        append_text: Some(append_text),
        // The picker's results (File ▸ Open and every one-file command).
        os_events: Some(os_events),
        ..recovery_services(Some(paths.recovery()))
    }
}
