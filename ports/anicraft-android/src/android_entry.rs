//! Android entry point for AniCraft: the upstream desktop shell (src/main.rs, compiled as this
//! crate's lib.rs) keeps its entire egui UI and engine unchanged; this module supplies only what
//! the desktop entry gets from the OS: the GameActivity's `AndroidApp` handle, the CJK fallback
//! font and the private data folder as HOME/XDG.
use winit::platform::android::activity::AndroidApp;

/// The Android entry point. winit's `android-activity` glue looks this symbol up in the cdylib,
/// so the name and the signature are fixed — hence `unsafe(no_mangle)` and `#[allow(unsafe_code)]`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("AniCraft"),
    );
    log::info!("anicraft-android: starting (AniCraft {})", env!("ANICRAFT_BUILT_VERSION"));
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

    // The same three steps the desktop `run()` takes before the window: the embedded interface
    // font joins the text library, the language is chosen, and the session starts on the demo.
    anicraft_engine::text::Fonts::register(crate::theme::embedded_fonts());
    crate::i18n::force(None);
    let session = anicraft_engine::Session::new(anicraft_engine::doc::sample::demo());

    let options = eframe::NativeOptions {
        android_app: Some(app),
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_title("AniCraft")
            .with_app_id("ai.storyteller.anicraft"),
        ..Default::default()
    };
    let result = eframe::run_native(
        "AniCraft",
        options,
        Box::new(move |cc| {
            crate::startup::log_adapter(cc.wgpu_render_state.as_ref());
            let mut a = crate::app::App::new(cc, session, None);
            if a.prefs.start_screen {
                crate::start::open(&mut a);
            }
            Ok(Box::new(Shell { app: a, font_done: false }))
        }),
    );
    if let Err(e) = result {
        log::error!("anicraft-android: eframe exited: {e}");
    }
}

/// Forwards the frame to the upstream app and appends the system CJK face once the theme's own
/// font definitions are live (after the first UI pass).
struct Shell {
    app: crate::app::App,
    font_done: bool,
}

impl eframe::App for Shell {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut self.app, ctx, raw);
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
