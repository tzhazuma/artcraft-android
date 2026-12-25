//! MaterialCraft on Android — GameActivity + eframe/wgpu, reusing the desktop engine and egui UI.
//!
//! What the desktop shell (apps/materialcraft/src/main.rs) gets from the OS, this crate takes from
//! the activity: `AndroidApp` for eframe and the private data folder as HOME/XDG. Launch profiles,
//! the Nightly session record and the control server are left out; `MaterialCraftApp::new` with
//! `StartOptions::default()` installs the same craft-ui runtime, fonts, settings store and dialogs.
#![cfg(target_os = "android")]

use materialcraft_ui_egui::MaterialCraftApp;
use winit::platform::android::activity::AndroidApp;

/// The Android entry point. winit's `android-activity` glue looks this symbol up in the cdylib,
/// so the name and the signature are fixed — hence `unsafe(no_mangle)` and `#[allow(unsafe_code)]`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("MaterialCraft"),
    );
    log::info!("materialcraft-android: starting (MaterialCraft {})", env!("CARGO_PKG_VERSION"));
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));

    // Put the app's private folder in charge of every XDG-style settings/cache path the desktop
    // code derives from HOME/XDG_* variables, so prefs, autosave and logs stay inside the sandbox.
    let data_dir = app.internal_data_path().or_else(|| app.external_data_path());
    if let Some(dir) = &data_dir {
        std::fs::create_dir_all(dir).ok();
        let home = dir.to_string_lossy().into_owned();
        let config = dir.join("config").to_string_lossy().into_owned();
        let cache = dir.join("cache").to_string_lossy().into_owned();
        let data = dir.join("data").to_string_lossy().into_owned();
        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_CONFIG_HOME", &config);
            std::env::set_var("XDG_CACHE_HOME", &cache);
            std::env::set_var("XDG_DATA_HOME", &data);
        }
        log::info!("data dir: {}", dir.display());
    }

    let session = materialcraft_engine::new_session();
    let options = eframe::NativeOptions {
        android_app: Some(app),
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_title("MaterialCraft")
            .with_app_id("ai.storyteller.materialcraft")
            .with_inner_size([1600.0, 960.0])
            .with_min_inner_size([960.0, 600.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "MaterialCraft",
        options,
        Box::new(move |cc| {
            let mut app = MaterialCraftApp::new(cc, session, materialcraft_ui_egui::StartOptions::default());
            app.build_version = env!("CARGO_PKG_VERSION").to_owned();
            app.build_commit = String::new();
            app.set_startup_update_check(false);
            Ok(Box::new(Shell { app, font_done: false }))
        }),
    );
    if let Err(e) = result {
        log::error!("materialcraft-android: eframe exited: {e}");
    }
}

/// Forwards the frame to the upstream app and appends the system CJK face once the runtime's own
/// font definitions are live (after the first UI pass).
struct Shell {
    app: MaterialCraftApp,
    font_done: bool,
}

impl eframe::App for Shell {
    fn auto_save_interval(&self) -> std::time::Duration {
        eframe::App::auto_save_interval(&self.app)
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::App::save(&mut self.app, storage);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut self.app, ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        eframe::App::logic(&mut self.app, ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        eframe::App::ui(&mut self.app, ui, frame);
        if !self.font_done {
            self.font_done = true;
            append_cjk_fallback(ui.ctx());
        }
    }

    fn on_exit(&mut self) {
        eframe::App::on_exit(&mut self.app);
    }
}

/// System font files that carry CJK, in preference order. egui's default fonts are Latin-only, so
/// without one of these every Chinese/Japanese/Korean glyph renders as a blank box.
const CJK_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoSansCJKsc-Regular.otf",
    "/system/fonts/NotoSansSC-Regular.otf",
    "/system/fonts/DroidSansFallbackFull.ttf",
    "/system/fonts/DroidSansFallback.ttf",
];

/// Append the system CJK face to whatever families the app's theme installed, keeping their own
/// faces first (they win; the system face only catches glyphs they lack). egui applies the new
/// definitions on the next pass, so this runs after the first UI pass, once the theme is live.
fn append_cjk_fallback(ctx: &egui::Context) {
    let Some((path, bytes)) = CJK_CANDIDATES
        .iter()
        .find_map(|p| std::fs::read(p).ok().map(|b| (*p, b)))
    else {
        log::warn!("no CJK system font found; CJK text will render as boxes");
        return;
    };
    let mut fonts = ctx.fonts(|f| f.definitions().clone());
    fonts.font_data.insert("system-cjk".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        if !list.iter().any(|n| n == "system-cjk") {
            list.push("system-cjk".to_owned());
        }
    }
    for family in fonts.families.keys().cloned().collect::<Vec<_>>() {
        if let egui::FontFamily::Name(_) = family {
            let list = fonts.families.entry(family).or_default();
            if !list.iter().any(|n| n == "system-cjk") {
                list.push("system-cjk".to_owned());
            }
        }
    }
    ctx.set_fonts(fonts);
    log::info!("CJK fallback font appended from {path}");
}
