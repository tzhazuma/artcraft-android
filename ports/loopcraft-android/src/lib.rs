//! LoopCraft on Android — GameActivity + eframe/wgpu, reusing the desktop engine and egui UI.
//!
//! The engine, timeline, mixer and theme are untouched: the same [`loopcraft_engine::Session`] and
//! [`loopcraft_ui_egui::LoopcraftApp`] the desktop shell builds are wired up here.
//!
//! Audio output is the desktop app's own cpal host (`apps/loopcraft/src/audio_out.rs`, included by
//! path): on Android cpal's default host is AAudio, so opening the stream through
//! [`loopcraft_ui_egui::AudioSettingsHost`] is what gives LoopCraft real hardware playback. The
//! desktop shell attaches that same host; without it the renderer is mixed but nothing pulls it.
#![cfg(target_os = "android")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use loopcraft_engine::Session;
use loopcraft_ui_egui::{LoopcraftApp, SystemReader};
use winit::platform::android::activity::AndroidApp;

/// The desktop app's cpal output host and the song clock it renders with. `apps/loopcraft` is a
/// binary crate, so its modules are included here by path: the same stream lifecycle (open,
/// fallback, retune, watchdog) runs against AAudio.
#[path = "../../loopcraft/src/song_clock.rs"]
mod song_clock;
#[path = "../../loopcraft/src/audio_out.rs"]
mod audio_out;

const TOUCH_SCALE: f32 = 1.0;

/// System font files that carry CJK, in preference order.
const CJK_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoSansCJKsc-Regular.otf",
    "/system/fonts/NotoSansSC-Regular.otf",
    "/system/fonts/DroidSansFallbackFull.ttf",
    "/system/fonts/DroidSansFallback.ttf",
];

/// The Android entry point, looked up by winit's `android-activity` glue.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("LoopCraft"),
    );
    log::info!("loopcraft-android: starting (LoopCraft {})", env!("CARGO_PKG_VERSION"));

    let data_dir = app.internal_data_path().or_else(|| app.external_data_path());
    if let Some(dir) = &data_dir {
        log::info!("loopcraft-android: data dir {}", dir.display());
        std::fs::create_dir_all(dir).ok();
        let d = dir.to_string_lossy().into_owned();
        // The engine's preferences, autosave and cache go through the XDG directories.
        unsafe {
            std::env::set_var("HOME", &d);
            std::env::set_var("XDG_DATA_HOME", format!("{d}/.local/share"));
            std::env::set_var("XDG_CONFIG_HOME", format!("{d}/.config"));
            std::env::set_var("XDG_CACHE_HOME", format!("{d}/.cache"));
            std::env::set_var("XDG_STATE_HOME", format!("{d}/.local/state"));
        }
    }

    let mut session = Session::default();
    session.keep_recent = true;
    session.view.welcome = loopcraft_engine::prefs::welcome(true);
    if let Err(e) = session.execute("file.new", &serde_json::json!({})) {
        log::warn!("loopcraft-android: file.new failed: {e}");
    }

    // The audio output: the same cpal/AAudio host the desktop app attaches. It pulls frames from
    // the session's renderer once the settings host opens the device (on the first frame).
    let input_device = Arc::new(Mutex::new(String::new()));
    let clock = Arc::new(song_clock::SongClock::default());
    let audio = audio_out::AudioHost::new(session.renderer.clone(), input_device).with_clock(clock);

    let options = eframe::NativeOptions {
        android_app: Some(app),
        viewport: egui::ViewportBuilder::default()
            .with_title("LoopCraft")
            .with_app_id("ai.storyteller.loopcraft"),
        ..Default::default()
    };

    let result = eframe::run_native(
        "LoopCraft",
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let system = SystemReader::start(move || ctx.request_repaint());
            let mut app = LoopcraftApp::new(session)
                .install(cc, system)
                .map_err(|e| format!("LoopCraft install: {e}"))?;
            let wake = cc.egui_ctx.clone();
            app.attach_audio_settings(Box::new(audio.with_waker(move || wake.request_repaint())));
            log::info!("loopcraft-android: cpal audio host attached (AAudio stream opens with the first frame)");
            Ok(Box::new(TouchShell::new(app, data_dir)))
        }),
    );
    if let Err(e) = result {
        log::error!("loopcraft-android: eframe exited: {e}");
    }
}

fn setup_fonts(ctx: &egui::Context) {
    let Some((path, bytes)) = CJK_CANDIDATES
        .iter()
        .find_map(|p| std::fs::read(p).ok().map(|b| (*p, b)))
    else {
        log::warn!("loopcraft-android: no CJK system font found; CJK text will render as boxes");
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("system-cjk".to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("system-cjk".to_owned());
    }
    ctx.set_fonts(fonts);
    log::info!("loopcraft-android: CJK fallback font {path}");
}

struct TouchShell {
    app: LoopcraftApp,
    data_dir: Option<PathBuf>,
    tuned: bool,
    font_done: bool,
    theme_fonts_live: bool,
}

impl TouchShell {
    fn new(app: LoopcraftApp, data_dir: Option<PathBuf>) -> Self {
        Self { app, data_dir, tuned: false, font_done: false, theme_fonts_live: false }
    }

    fn tune(ctx: &egui::Context) {
        let before = ctx.pixels_per_point();
        if (TOUCH_SCALE - 1.0).abs() > f32::EPSILON {
            ctx.set_pixels_per_point((before * TOUCH_SCALE).min(4.0));
        }
        ctx.all_styles_mut(|style| {
            style.spacing.interact_size = egui::vec2(40.0, 40.0);
            style.spacing.button_padding = egui::vec2(10.0, 8.0);
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.slider_width = style.spacing.slider_width.max(160.0);
            style.interaction.show_tooltips_only_when_still = true;
        });
        let rect = ctx.viewport_rect();
        log::info!(
            "loopcraft-android: touch mode applied (ppp {before}, logical {}x{} pt)",
            rect.width().round(),
            rect.height().round(),
        );
    }

    /// A prominent transport bar for the phone: drives the same engine commands as the toolbar's
    /// play button (`transport.play` / `transport.stop`), which makes the cpal stream audible.
    /// On a brand-new empty project nothing plays, so "Demo + Play" loads the bundled First Light
    /// song first, giving an immediate audible test of the AAudio output.
    fn audio_bar(&mut self, ctx: &egui::Context) {
        egui::Area::new(egui::Id::new("loopcraft-android-audio-bar"))
            .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(12.0, -12.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(egui::RichText::new("▶ Play").size(18.0))).clicked() {
                            log::info!("loopcraft-android: Play pressed");
                            self.app.invoke("transport.play");
                        }
                        if ui.add(egui::Button::new(egui::RichText::new("■ Stop").size(18.0))).clicked() {
                            log::info!("loopcraft-android: Stop pressed");
                            self.app.invoke("transport.stop");
                        }
                        if ui.add(egui::Button::new(egui::RichText::new("♪ Demo + Play").size(18.0))).clicked() {
                            log::info!("loopcraft-android: loading demo song 'First Light' and playing it");
                            self.app.invoke("file.openDemo");
                            self.app.invoke("transport.play");
                        }
                    });
                });
            });
    }
}

impl eframe::App for TouchShell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        eframe::App::logic(&mut self.app, ctx, _frame);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        eframe::App::raw_input_hook(&mut self.app, ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui, _frame);
        if !self.tuned {
            self.tuned = true;
            Self::tune(ui.ctx());
        }
        if !self.font_done && self.theme_fonts_live {
            self.font_done = true;
            append_cjk_fallback(ui.ctx());
        }
        if !self.theme_fonts_live
            && ui.ctx().fonts(|f| f.definitions().families.keys().any(|k| matches!(k, egui::FontFamily::Name(_))))
        {
            self.theme_fonts_live = true;
        }
        self.audio_bar(ui.ctx());
    }

    fn on_exit(&mut self) {
        let _ = &self.data_dir;
    }
}

fn append_cjk_fallback(ctx: &egui::Context) {
    let Some((path, bytes)) = CJK_CANDIDATES
        .iter()
        .find_map(|p| std::fs::read(p).ok().map(|b| (*p, b)))
    else {
        return;
    };
    ctx.all_styles_mut(|_| {});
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
    log::info!("loopcraft-android: CJK fallback appended from {path}");
}
