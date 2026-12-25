//! TextureCraft on Android — GameActivity + eframe/wgpu, reusing the desktop engine and egui UI.
//!
//! What the desktop shell (apps/texturecraft/src/main.rs) gets from the OS, this crate takes from
//! the activity: `AndroidApp` for eframe, the private data folder as HOME/XDG, and the system CJK
//! font as an egui fallback. The desktop shell's launch profiles, Nightly session record, taskbar
//! icon and pen tablet adapter are left out; the UI, docks, viewports and engine are the same.
#![cfg(target_os = "android")]

use texturecraft_ui_egui::TextureCraftApp;
use winit::platform::android::activity::AndroidApp;

/// The Android entry point. winit's `android-activity` glue looks this symbol up in the cdylib,
/// so the name and the signature are fixed — hence `unsafe(no_mangle)` and `#[allow(unsafe_code)]`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("TextureCraft"),
    );
    log::info!("texturecraft-android: starting (TextureCraft {})", env!("CARGO_PKG_VERSION"));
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

    texturecraft_ui_egui::i18n::set_language(texturecraft_ui_egui::i18n::os_language());
    if let Some(dir) = &data_dir {
        let _ = texturecraft_ui_egui::ui_state_store::FILE.set(dir.join("ui.json"));
    }
    TextureCraftApp::configure_shader_cache(env!("CARGO_PKG_VERSION"));
    let session = match texturecraft_engine::Session::closed() {
        Ok(s) => s,
        Err(e) => {
            log::error!("texturecraft-android: could not open an empty session: {e}");
            return;
        }
    };

    let backend = craft_host::target::Backend::from_env();
    let frame_decision = texturecraft_ui_egui::titlebar::TitleBar::decide(false, backend);
    let title_bar = texturecraft_ui_egui::titlebar::TitleBar::of(&frame_decision.frame);
    let viewport = texturecraft_ui_egui::titlebar::viewport(
        &frame_decision,
        egui::ViewportBuilder::default()
            .with_title("TextureCraft")
            .with_app_id("ai.storyteller.texturecraft")
            .with_inner_size([1600.0, 960.0])
            .with_min_inner_size([960.0, 600.0]),
    );
    let options = eframe::NativeOptions {
        android_app: Some(app),
        renderer: eframe::Renderer::Wgpu,
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        "TextureCraft",
        options,
        Box::new(move |cc| {
            texturecraft_ui_egui::framework::install(&cc.egui_ctx, frame_decision, backend)
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?;
            let mut app = TextureCraftApp::new(cc, session);
            app.title_bar = title_bar;
            app.set_startup_update_check(false);
            Ok(Box::new(Shell { app, font_done: false }))
        }),
    );
    if let Err(e) = result {
        log::error!("texturecraft-android: eframe exited: {e}");
    }
}

/// Forwards the frame to the upstream app and appends the system CJK face once the theme's own
/// font definitions are live (after the first UI pass).
struct Shell {
    app: TextureCraftApp,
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
        texturecraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        eframe::App::ui(&mut self.app, ui, frame);
        if !self.font_done {
            self.font_done = true;
            append_cjk_fallback(ui.ctx());
        }
    }

    fn on_exit(&mut self) {
        self.app.finish_session();
        self.app.save_shader_cache();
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
