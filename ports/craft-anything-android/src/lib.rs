//! Craft Anything on Android — GameActivity + eframe/wgpu, reusing the desktop engine and egui UI.
//!
//! The engine, the AI hub and the egui workbench are the same crates the desktop `apps/craft-anything`
//! starts; this shell only replaces what the desktop gets from the OS:
//!
//! | Desktop (`apps/craft-anything`) | Android (this crate) |
//! |---|---|
//! | `prepare_launch`, nightly profiles | none: the stable workspace build starts directly |
//! | `config_dir()` from `HOME`/`XDG_CONFIG_HOME` | [`AndroidApp::internal_data_path`] via the config dir override |
//! | `rfd` file dialogs, `arboard` clipboard | not wired yet: `rfd` answers "cancelled", the clipboard is empty |
//! | `desktop.log` file logger + watchdog | `android_logger` (logcat) |
//! | desktop-sized window | [`TouchShell`] enlarges touch targets |
#![cfg(target_os = "android")]

use std::path::PathBuf;
use std::sync::Arc;

use craft_anything_ai::AiHub;
use craft_anything_engine::{Engine, Session, Settings};
use craft_anything_ui_egui::CraftApp;
use winit::platform::android::activity::AndroidApp;

/// How much to scale the desktop layout up on a phone. The workbench is desktop-shaped, so scaling
/// only shrinks the logical viewport further; the shell keeps `1.0` and leaves layout at 1:1.
const TOUCH_SCALE: f32 = 1.0;

/// System font files that carry CJK, in preference order. Egui's default fonts are Latin-only, so
/// without one of these every Chinese/Japanese/Korean glyph renders as a blank box.
const CJK_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoSansCJKsc-Regular.otf",
    "/system/fonts/NotoSansSC-Regular.otf",
    "/system/fonts/DroidSansFallbackFull.ttf",
    "/system/fonts/DroidSansFallback.ttf",
];

/// The Android entry point. winit's `android-activity` glue looks this symbol up in the cdylib,
/// so the name and the signature are fixed — hence `unsafe(no_mangle)` and the crate-level
/// `unsafe_code = "deny"` rather than the workspace's `forbid`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("CraftAnything"),
    );
    log::info!(
        "craft-anything-android: starting (Craft Anything {})",
        env!("CARGO_PKG_VERSION")
    );

    let data_dir = app.internal_data_path().or_else(|| app.external_data_path());
    if let Some(dir) = &data_dir {
        log::info!("craft-anything-android: data dir {}", dir.display());
        std::fs::create_dir_all(dir).ok();
        let config = dir.join("config");
        std::fs::create_dir_all(&config).ok();
        if craft_anything_engine::settings::set_config_dir_override(config).is_err() {
            log::warn!("craft-anything-android: the config dir override was already selected");
        }
    }

    let settings = Settings::load();
    let mut session = Session::new(settings);
    let plugins = craft_anything_engine::plugins::install(&mut session);
    let mut layer_tools = craft_anything_ai::tools();
    layer_tools.extend(craft_anything_setup::tools::specs());
    let engine = Engine::shared_with(session, layer_tools, plugins);
    let hub = Arc::new(AiHub::new(engine.clone()));
    match hub.ensure_session_id() {
        Ok(true) => log::info!("craft-anything-android: made this installation's OpenCode Go session id"),
        Ok(false) => {}
        Err(e) => log::warn!("craft-anything-android: couldn't save the OpenCode Go session id: {e}"),
    }

    let options = eframe::NativeOptions {
        android_app: Some(app),
        viewport: egui::ViewportBuilder::default()
            .with_title("Craft Anything")
            .with_app_id("ai.storyteller.craftanything"),
        ..Default::default()
    };

    let result = eframe::run_native(
        "Craft Anything",
        options,
        Box::new(move |cc| {
            CraftApp::setup_context(&cc.egui_ctx);
            let mut app = CraftApp::new(engine, hub);
            app.load_prefs(cc.storage);
            app.install_menu_bar(&cc.egui_ctx);
            Ok(Box::new(TouchShell::new(app, data_dir)))
        }),
    );
    if let Err(e) = result {
        log::error!("craft-anything-android: eframe exited: {e}");
    }
}

/// The eframe app: forward everything to [`CraftApp`] and apply the phone adjustments.
struct TouchShell {
    app: CraftApp,
    data_dir: Option<PathBuf>,
    /// The one-shot touch tuning has run (after Craft Anything's own theme is in place).
    tuned: bool,
    /// The system CJK face has been appended to the theme's font definitions.
    font_done: bool,
}

impl TouchShell {
    fn new(app: CraftApp, data_dir: Option<PathBuf>) -> Self {
        Self { app, data_dir, tuned: false, font_done: false }
    }

    fn tune(ctx: &egui::Context) {
        let before = ctx.pixels_per_point();
        if (TOUCH_SCALE - 1.0).abs() > f32::EPSILON {
            ctx.set_pixels_per_point((before * TOUCH_SCALE).min(4.0));
        }
        ctx.all_styles_mut(|style| {
            // Touch targets: comfortable minimum, roomier padding, a little more separation so
            // neighbouring buttons are harder to hit by accident.
            style.spacing.interact_size = egui::vec2(40.0, 40.0);
            style.spacing.button_padding = egui::vec2(10.0, 8.0);
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.slider_width = style.spacing.slider_width.max(160.0);
            // A resting finger must not raise a tooltip.
            style.interaction.show_tooltips_only_when_still = true;
        });
        let rect = ctx.viewport_rect();
        log::info!(
            "craft-anything-android: touch mode applied (ppp {before}, logical {}×{} pt)",
            rect.width().round(),
            rect.height().round(),
        );
    }
}

impl eframe::App for TouchShell {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        eframe::App::logic(&mut self.app, ctx, frame);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut self.app, ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        eframe::App::ui(&mut self.app, ui, frame);
        if !self.tuned {
            self.tuned = true;
            Self::tune(ui.ctx());
        }
        // The theme's own font definitions only become visible a frame after the install;
        // appending the CJK face any earlier would drop the theme's own families.
        if !self.font_done
            && ui
                .ctx()
                .fonts(|f| f.definitions().families.keys().any(|k| matches!(k, egui::FontFamily::Name(_))))
        {
            self.font_done = true;
            append_cjk_fallback(ui.ctx());
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::App::save(&mut self.app, storage);
    }

    fn on_exit(&mut self) {
        eframe::App::on_exit(&mut self.app);
        if let Some(dir) = &self.data_dir {
            log::info!("craft-anything-android: exiting; data in {}", dir.display());
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        eframe::App::clear_color(&self.app, visuals)
    }
}

/// Append the system CJK face to whatever families the theme has installed, keeping the theme's
/// own order (its faces win; the system face only catches glyphs they lack).
fn append_cjk_fallback(ctx: &egui::Context) {
    let Some((path, bytes)) = CJK_CANDIDATES
        .iter()
        .find_map(|p| std::fs::read(p).ok().map(|b| (*p, b)))
    else {
        log::warn!("craft-anything-android: no CJK system font found; CJK text will render as boxes");
        return;
    };
    let mut fonts = ctx.fonts(|f| f.definitions().clone());
    fonts
        .font_data
        .insert("system-cjk".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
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
    log::info!("craft-anything-android: CJK fallback appended from {path}");
}
