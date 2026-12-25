//! BoxCraft on Android — GameActivity + eframe/wgpu, reusing the desktop engine and egui UI.
//!
//! The library, machine list and editor are untouched: the same [`boxcraft_ui_egui::Desktop`] the
//! desktop shell builds is driven here through [`craft_ui::shell::app::ShellApp`].
#![cfg(target_os = "android")]

use boxcraft_ui_egui::Desktop;
use craft_behavior::placement::Defaults;
use craft_ui::runtime::frame::{FrameInput, FrameOutput, request_repaint_after};
use craft_ui::shell::app::{AppSpec, ShellApp};
use craft_ui::shell::embed;
use craft_ui::{InstallSpec, fonts};
use winit::platform::android::activity::AndroidApp;

const APP_ID: &str = "ai.storyteller.boxcraft";
const APP_TITLE: &str = "BoxCraft";

const CJK_CANDIDATES: &[&str] = &[
    "/system/fonts/NotoSansCJK-Regular.ttc",
    "/system/fonts/NotoSansCJKsc-Regular.otf",
    "/system/fonts/NotoSansSC-Regular.otf",
    "/system/fonts/DroidSansFallbackFull.ttf",
    "/system/fonts/DroidSansFallback.ttf",
];

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("BoxCraft"),
    );
    log::info!("boxcraft-android: starting (BoxCraft {})", env!("CARGO_PKG_VERSION"));

    let data_dir = app.internal_data_path().or_else(|| app.external_data_path());
    if let Some(dir) = &data_dir {
        log::info!("boxcraft-android: data dir {}", dir.display());
        std::fs::create_dir_all(dir).ok();
        let d = dir.to_string_lossy().into_owned();
        unsafe {
            std::env::set_var("HOME", &d);
            std::env::set_var("XDG_DATA_HOME", format!("{d}/.local/share"));
            std::env::set_var("XDG_CONFIG_HOME", format!("{d}/.config"));
            std::env::set_var("XDG_CACHE_HOME", format!("{d}/.cache"));
            std::env::set_var("XDG_STATE_HOME", format!("{d}/.local/state"));
        }
    }
    let root = data_dir.clone().unwrap_or_else(|| std::path::PathBuf::from("."));
    let preferences = boxcraft_engine::PreferenceStore::open_at(&root);

    let spec = AppSpec::new(APP_ID, APP_TITLE, Defaults::new([1000., 700.], [790., 520.]));
    let mut options = craft_ui::shell::app::native_options(&spec);
    options.android_app = Some(app);

    let result = eframe::run_native(
        APP_ID,
        options,
        Box::new(move |cc| {
            setup_fonts(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let system = craft_ui::runtime::env::SystemReader::start(move || ctx.request_repaint());
            let install = InstallSpec::new(spec.shell_info, spec.window_system)
                .placement(spec.placement)
                .system(system)
                .app_id(spec.app_id.clone())
                .open_links(craft_platform::open::open_external);
            let ui_fonts = fonts::UiFonts::new(&fonts::I18nScripts);
            embed::install(&cc.egui_ctx, install, &ui_fonts)
                .map_err(|e| format!("BoxCraft install: {e}"))?;

            let (manager, note) = boxcraft_ui_egui::open_library(None, preferences.get())
                .map_err(|e| format!("BoxCraft library: {e}"))?;
            let desktop = Desktop::with_preferences(&cc.egui_ctx, manager, None, preferences, note)
                .with_display_version(env!("CARGO_PKG_VERSION"));
            Ok(Box::new(AndroidDriver { app: desktop }))
        }),
    );
    if let Err(e) = result {
        log::error!("boxcraft-android: eframe exited: {e}");
    }
}

fn frame_input_of(app: &mut Desktop, ctx: &egui::Context, mut output: FrameOutput) -> FrameInput {
    for (request, error) in &output.open_failures {
        log::warn!("open request {request:?} failed: {error}");
    }
    if let Some(follow) = app.suite_follow() {
        follow.take_dropped(&mut output);
    }
    app.output(output);
    let mut input = app.frame_input();
    if let Some(follow) = app.suite_follow() {
        follow.frame(ctx, &mut input);
    }
    input
}

fn logic_of(app: &mut Desktop, ctx: &egui::Context) {
    app.logic(ctx);
    let now = craft_ui::runtime::motion::now();
    if let Some(due) = app.tick(now) {
        request_repaint_after(ctx, due.saturating_duration_since(now).as_secs_f64());
    }
    embed::logic(ctx, || app.close_requested());
}

struct AndroidDriver {
    app: Desktop,
}

impl eframe::App for AndroidDriver {
    fn raw_input_hook(&mut self, ctx: &egui::Context, _raw: &mut egui::RawInput) {
        embed::before_input(ctx, |output| frame_input_of(&mut self.app, ctx, output));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        logic_of(&mut self.app, ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
    }
}

fn setup_fonts(ctx: &egui::Context) {
    let Some((path, bytes)) = CJK_CANDIDATES
        .iter()
        .find_map(|p| std::fs::read(p).ok().map(|b| (*p, b)))
    else {
        log::warn!("boxcraft-android: no CJK system font found; CJK text will render as boxes");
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
    log::info!("boxcraft-android: CJK fallback font {path}");
}
