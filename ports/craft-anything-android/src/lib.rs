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
//!
//! Online AI: the shell adds an "Online AI Setup" window (API kind, base URL, API key, model)
//! that talks to the API through [`craft_anything_ai::AiHub`]'s own blocking helpers on a worker
//! thread and saves the backend through the same `AiConfig`/`KeyStore` paths Settings → AI uses.
//! It also carries the manifest's INTERNET permission and allows cleartext HTTP so local LAN
//! Ollama / LM Studio servers work beside the rustls HTTPS cloud APIs.
#![cfg(target_os = "android")]

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;

use craft_anything_ai::{AiHub, BackendConfig, BackendKind, KeyStore, Role, TestReport};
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
    // The phone-side way to enter an API backend + key: the desktop Settings → AI form expects
    // a desktop keyring; this panel saves through the same hub (`add_backend` → config.toml +
    // ai-keys.toml under the app's private config dir) and selects it for the roles.
    let ai_setup = AiSetup::new(hub.clone());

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
            log::info!("craft-anything-android: online AI setup panel available");
            Ok(Box::new(TouchShell::new(app, data_dir, ai_setup)))
        }),
    );
    if let Err(e) = result {
        log::error!("craft-anything-android: eframe exited: {e}");
    }
}

/// One backend kind the setup panel can add. Both are the upstream API kinds that speak to hosted
/// LLMs (OpenAI-compatible covers OpenAI, DeepSeek, Kimi/Moonshot, OpenRouter, Groq, Ollama, ...).
#[derive(Clone, Copy, PartialEq, Eq)]
enum SetupKind {
    OpenAiCompatible,
    Anthropic,
}

impl SetupKind {
    const ALL: [Self; 2] = [Self::OpenAiCompatible, Self::Anthropic];

    fn label(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "OpenAI-compatible API",
            Self::Anthropic => "Anthropic (Claude) API",
        }
    }

    fn kind(self) -> BackendKind {
        match self {
            Self::OpenAiCompatible => BackendKind::OpenaiCompatible,
            Self::Anthropic => BackendKind::Anthropic,
        }
    }

    fn default_base(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com",
        }
    }

    fn base_hint(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => {
                "OpenAI-compatible base URL with /v1: https://api.openai.com/v1, https://api.deepseek.com/v1, \
                 https://api.moonshot.cn/v1, https://openrouter.ai/api/v1, or a LAN server like http://192.168.1.20:11434/v1"
            }
            Self::Anthropic => "Anthropic base URL without /v1: https://api.anthropic.com",
        }
    }
}

/// What a background API request reports back to the UI thread.
enum JobDone {
    Models(Result<Vec<String>, String>),
    Test(Result<TestReport, String>),
}

/// Rebuild an upstream `ToolError`'s message (we don't depend on `craft-anything-evidence`
/// directly; the fields are public on the value the hub returns).
fn tool_msg(message: String, remediation: Option<String>) -> String {
    match remediation {
        Some(r) if !r.trim().is_empty() => format!("{message} — {r}"),
        _ => message,
    }
}

/// A bounded single-line excerpt for the status line.
fn snippet(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let mut out: String = flat.chars().take(max).collect();
        out.push('…');
        out
    }
}

/// The "Online AI Setup" panel: configure one API backend from the phone and verify it with real
/// `AiHub::list_models_at` / `AiHub::test_config` requests on a worker thread, then save it via
/// `AiHub::add_backend` (the same path Settings → AI writes) and choose it for the roles.
struct AiSetup {
    hub: Arc<AiHub>,
    open: bool,
    name: String,
    kind: SetupKind,
    base_url: String,
    key: String,
    model: String,
    status: String,
    busy: bool,
    job_rx: Option<Receiver<JobDone>>,
    models: Vec<String>,
}

impl AiSetup {
    fn new(hub: Arc<AiHub>) -> Self {
        let cfg = hub.config();
        let existing = cfg
            .backends
            .iter()
            .find(|b| matches!(b.config.kind, BackendKind::OpenaiCompatible | BackendKind::Anthropic));
        let (name, kind, base_url, model) = match existing {
            Some(b) => {
                let kind = if b.config.kind == BackendKind::Anthropic { SetupKind::Anthropic } else { SetupKind::OpenAiCompatible };
                let base_url = b
                    .config
                    .base_url
                    .clone()
                    .filter(|u| !u.trim().is_empty())
                    .unwrap_or_else(|| kind.default_base().to_string());
                (b.config.name.clone(), kind, base_url, b.config.model.clone())
            }
            None => (
                "Online AI".to_string(),
                SetupKind::OpenAiCompatible,
                SetupKind::OpenAiCompatible.default_base().to_string(),
                String::new(),
            ),
        };
        Self {
            hub,
            open: false,
            name,
            kind,
            base_url,
            key: String::new(),
            model,
            status: "Enter an endpoint, key and model, then List models / Test connection / Save & use.".into(),
            busy: false,
            job_rx: None,
            models: Vec::new(),
        }
    }

    fn config(&self) -> BackendConfig {
        let base = self.base_url.trim().trim_end_matches('/');
        BackendConfig {
            name: self.name.trim().to_string(),
            kind: self.kind.kind(),
            model: self.model.trim().to_string(),
            base_url: (!base.is_empty()).then(|| base.to_string()),
            ssh_host: None,
            enabled: true,
        }
    }

    fn poll(&mut self) {
        let Some(rx) = &self.job_rx else { return };
        match rx.try_recv() {
            Ok(done) => {
                self.job_rx = None;
                self.busy = false;
                match done {
                    JobDone::Models(Ok(models)) => {
                        self.models = models;
                        if self.model.trim().is_empty() {
                            if let Some(first) = self.models.first() {
                                self.model = first.clone();
                            }
                        }
                        self.status = format!(
                            "Server answered with {} model(s). Pick one below or type another, then Test connection / Save & use.",
                            self.models.len()
                        );
                        log::info!("craft-anything-android: online AI listed {} model(s)", self.models.len());
                    }
                    JobDone::Models(Err(e)) => {
                        self.status = format!("List models failed: {e}");
                        log::warn!("craft-anything-android: online AI list models failed: {e}");
                    }
                    JobDone::Test(Ok(report)) => {
                        self.status = format!(
                            "Connection OK: {} / {} answered in {} ms: {}",
                            report.backend,
                            report.model,
                            report.latency_ms,
                            snippet(&report.reply, 200)
                        );
                        log::info!(
                            "craft-anything-android: online AI test OK ({} ms, model {})",
                            report.latency_ms,
                            report.model
                        );
                    }
                    JobDone::Test(Err(e)) => {
                        self.status = format!("Connection test failed: {e}");
                        log::warn!("craft-anything-android: online AI test failed: {e}");
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.job_rx = None;
                self.busy = false;
                self.status = "The background API request stopped unexpectedly.".into();
            }
        }
    }

    fn spawn<F>(&mut self, ctx: &egui::Context, job: F)
    where
        F: FnOnce() -> JobDone + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        match std::thread::Builder::new().name("ai-setup".into()).spawn(move || {
            let done = job();
            let _ = tx.send(done);
            ctx.request_repaint();
        }) {
            Ok(_) => {
                self.job_rx = Some(rx);
                self.busy = true;
            }
            Err(e) => self.status = format!("Couldn't start the background request: {e}"),
        }
    }

    /// The API key to use: what is typed now, else the one already saved for this backend name
    /// in the app's `KeyStore` (`ai-keys.toml` under the private config dir on Android).
    fn key_for(&self, name: &str, typed: String) -> Option<String> {
        let typed = typed.trim().to_string();
        if !typed.is_empty() { Some(typed) } else { KeyStore::system().get(name) }
    }

    fn start_list(&mut self, ctx: &egui::Context) {
        let cfg = self.config();
        if cfg.name.is_empty() {
            self.status = "Give the backend a name first.".into();
            return;
        }
        if cfg.base_url.is_none() {
            self.status = "Enter the API base URL first.".into();
            return;
        }
        let (name, kind, base, typed) = (cfg.name.clone(), cfg.kind, cfg.base_url.clone(), self.key.clone());
        let hub = self.hub.clone();
        self.status = format!("Listing models from {name}…");
        self.spawn(ctx, move || {
            let key = {
                let typed = typed.trim();
                if typed.is_empty() { KeyStore::system().get(&name) } else { Some(typed.to_string()) }
            };
            let result = hub
                .list_models_at(kind, base.as_deref(), key)
                .map_err(|e| tool_msg(e.message, e.remediation));
            JobDone::Models(result)
        });
    }

    fn start_test(&mut self, ctx: &egui::Context) {
        let cfg = self.config();
        if cfg.name.is_empty() {
            self.status = "Give the backend a name first.".into();
            return;
        }
        if cfg.base_url.is_none() {
            self.status = "Enter the API base URL first.".into();
            return;
        }
        let (name, typed) = (cfg.name.clone(), self.key.clone());
        let hub = self.hub.clone();
        self.status = format!("Testing {name}: sending a tiny request through the upstream AI client…");
        self.spawn(ctx, move || {
            let key = {
                let typed = typed.trim();
                if typed.is_empty() { KeyStore::system().get(&name) } else { Some(typed.to_string()) }
            };
            let result = hub.test_config(&cfg, key).map_err(|e| tool_msg(e.message, e.remediation));
            JobDone::Test(result)
        });
    }

    fn save(&mut self) -> Result<(), String> {
        let cfg = self.config();
        if cfg.name.is_empty() {
            return Err("Give the backend a name.".into());
        }
        if cfg.base_url.is_none() {
            return Err("Enter the API base URL.".into());
        }
        if cfg.model.is_empty() && cfg.kind == BackendKind::OpenaiCompatible {
            return Err("Enter a model name (or press List models and pick one).".into());
        }
        let typed = self.key.trim().to_string();
        let key = (!typed.is_empty()).then_some(typed);
        let name = cfg.name.clone();
        self.hub
            .add_backend(cfg.clone(), key)
            .map_err(|e| tool_msg(e.message, e.remediation))?;
        let mut failures = Vec::new();
        for role in [Role::Lead, Role::Builder, Role::Worker] {
            if let Err(e) = self.hub.set_role(role, Some(&name)) {
                failures.push(tool_msg(e.message, e.remediation));
            }
        }
        self.key.clear();
        self.models.clear();
        let stored = self.hub.saved_backend_key(&name).unwrap_or(false);
        if failures.is_empty() {
            self.status = format!(
                "Saved {name} ({}, {}) to config.toml and set it as Lead + Builder + Worker. API key stored in app config: {}. Open Settings → AI to see it.",
                cfg.kind.label(),
                if cfg.model.is_empty() { "server default model" } else { cfg.model.as_str() },
                if stored { "yes" } else { "no" }
            );
            log::info!("craft-anything-android: saved online AI backend {name} (key stored: {stored})");
            Ok(())
        } else {
            self.status = format!(
                "Saved {name}, but choosing it for every role failed: {}",
                failures.join("; ")
            );
            Ok(())
        }
    }

    fn panel(&mut self, ui: &mut egui::Ui) {
        let width = (ui.available_width() - 8.0).max(260.0);
        ui.add(
            egui::Label::new(
                "Configure an online LLM for upstream Craft Anything (agent loop, tools, streaming). \
                 Saved through the app's own AI config and key store, so Settings → AI and conversations use it.",
            )
            .wrap(),
        );
        ui.separator();
        egui::Grid::new("online-ai-setup-grid")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label("Backend");
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .hint_text("e.g. Online AI")
                        .desired_width(width - 90.0),
                );
                ui.end_row();

                ui.label("API kind");
                let before = self.kind;
                egui::ComboBox::from_id_salt("online-ai-setup-kind")
                    .selected_text(self.kind.label())
                    .width(width - 90.0)
                    .show_ui(ui, |ui| {
                        for kind in SetupKind::ALL {
                            ui.selectable_value(&mut self.kind, kind, kind.label());
                        }
                    });
                if self.kind != before {
                    let old_default = before.default_base();
                    if self.base_url.trim().is_empty() || self.base_url.trim() == old_default {
                        self.base_url = self.kind.default_base().to_string();
                    }
                    self.models.clear();
                }
                ui.end_row();

                ui.label("Base URL");
                ui.add(
                    egui::TextEdit::singleline(&mut self.base_url)
                        .hint_text(self.kind.default_base())
                        .desired_width(width - 90.0),
                );
                ui.end_row();

                ui.label("API key");
                ui.add(
                    egui::TextEdit::singleline(&mut self.key)
                        .password(true)
                        .hint_text("sk-… / sk-ant-… (blank keeps the saved key)")
                        .desired_width(width - 90.0),
                );
                ui.end_row();

                ui.label("Model");
                ui.add(
                    egui::TextEdit::singleline(&mut self.model)
                        .hint_text("e.g. gpt-5, deepseek-chat, kimi-k2, claude-sonnet-4-5")
                        .desired_width(width - 90.0),
                );
                ui.end_row();
            });
        ui.add(egui::Label::new(egui::RichText::new(self.kind.base_hint()).small()).wrap());
        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Contacting the API…");
            });
        }
        ui.add_space(4.0);
        let busy = self.busy;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!busy, egui::Button::new("List models")).clicked() {
                self.start_list(ui.ctx());
            }
            if ui.add_enabled(!busy, egui::Button::new("Test connection")).clicked() {
                self.start_test(ui.ctx());
            }
            if ui.add_enabled(!busy, egui::Button::new("Save & use")).clicked() {
                if let Err(e) = self.save() {
                    self.status = e;
                }
            }
        });
        if !self.models.is_empty() {
            ui.add_space(4.0);
            ui.label(format!("Models listed by the server ({}); click one to choose it:", self.models.len()));
            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                for m in &self.models {
                    let selected = self.model.trim() == m;
                    if ui.selectable_label(selected, m).clicked() {
                        self.model = m.clone();
                    }
                }
            });
        }
        ui.add_space(6.0);
        ui.separator();
        ui.add(egui::Label::new(egui::RichText::new(&self.status).strong()).wrap());
        let backends = self.hub.config().backends;
        let api: Vec<_> = backends
            .iter()
            .filter(|b| !b.config.kind.is_harness())
            .collect();
        if !api.is_empty() {
            ui.add_space(4.0);
            ui.add(egui::Label::new(egui::RichText::new("Saved API backends:").small()).wrap());
            for b in api {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!(
                            "• {} — {} ({}){}",
                            b.config.name,
                            if b.config.model.is_empty() { "server default" } else { b.config.model.as_str() },
                            b.config.kind.label(),
                            if b.config.enabled { "" } else { ", off" }
                        ))
                        .small(),
                    )
                    .wrap(),
                );
            }
        }
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "Config dir: {}",
                    craft_anything_engine::settings::config_dir().display()
                ))
                .small(),
            )
            .wrap(),
        );
    }

    fn ui(&mut self, ctx: &egui::Context) {
        self.poll();
        egui::Area::new(egui::Id::new("craft-anything-ai-setup-toggle"))
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-6.0, 6.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    if ui
                        .add(egui::Button::new(egui::RichText::new("AI Setup").size(15.0)))
                        .clicked()
                    {
                        self.open = !self.open;
                    }
                });
            });
        if !self.open {
            return;
        }
        let mut open = self.open;
        egui::Window::new("Online AI Setup")
            .open(&mut open)
            .collapsible(true)
            .resizable(true)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .default_width(460.0)
            .show(ctx, |ui| {
                self.panel(ui);
            });
        self.open = open;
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
    /// The phone-side online AI setup window (independent of the desktop Settings → AI dialog).
    ai: AiSetup,
}

impl TouchShell {
    fn new(app: CraftApp, data_dir: Option<PathBuf>, ai: AiSetup) -> Self {
        Self { app, data_dir, tuned: false, font_done: false, ai }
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
        self.ai.ui(ui.ctx());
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
