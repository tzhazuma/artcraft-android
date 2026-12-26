//! The Android shell around the unchanged desktop `StencilApp`.
//!
//! `StencilApp` keeps its document, Send settings and UI; this wrapper adds one floating egui
//! window, "Cut to Machine (USB / Bluetooth)", that builds a real `craft_machine::CutJob` from the
//! current document and Send settings, encodes it with the upstream GP-GL / HP-GL / DMPL / G-code
//! protocol implementation (`craft_machine::dry_run` / `MachineDriver`), and streams it over the
//! Android USB OTG bulk or Bluetooth SPP transport.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use eframe::App as _;
use stencilcraft::StencilApp;
use stencilcraft_machine as machine;

use crate::job::{self, CutSettings};
use crate::jni_bridge;
use crate::transport::{BtTransport, UsbTransport};

#[derive(Clone, Debug)]
enum JobPhase {
    Idle,
    Running(String),
    Done(String),
    Error(String),
}

impl Default for JobPhase {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(Clone, Debug, Default)]
struct JobState {
    phase: JobPhase,
    events: Vec<String>,
}

struct ProgressHooks {
    state: Arc<Mutex<JobState>>,
    ctx: egui::Context,
}

impl ProgressHooks {
    fn update(&mut self, phase: JobPhase, event: Option<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.phase = phase;
            if let Some(event) = event {
                state.events.push(event);
                let excess = state.events.len().saturating_sub(8);
                if excess > 0 {
                    state.events.drain(0..excess);
                }
            }
        }
        self.ctx.request_repaint();
    }
}

impl machine::SessionHooks for ProgressHooks {
    fn wait(&mut self) {
        std::thread::sleep(Duration::from_millis(100));
    }

    fn event(&mut self, event: machine::DriverEvent) {
        match event {
            machine::DriverEvent::Identified(version) => {
                self.update(
                    JobPhase::Running(format!("Device firmware: {version}")),
                    Some(format!("firmware: {version}")),
                );
            }
            machine::DriverEvent::Status(status) => {
                self.update(JobPhase::Running(format!("Machine status: {status:?}")), None);
            }
            machine::DriverEvent::Waiting(what) => {
                self.update(JobPhase::Running(format!("Waiting for {what}")), Some(format!("waiting: {what}")));
            }
            machine::DriverEvent::Sent { bytes, total } => {
                self.update(
                    JobPhase::Running(format!("Sent {bytes} of {total} bytes")),
                    Some(format!("sent {bytes}/{total} bytes")),
                );
            }
            machine::DriverEvent::Done => {
                self.update(JobPhase::Running("Finishing job...".to_string()), None);
            }
        }
    }
}

enum Target {
    Usb(i32),
    Bluetooth(String),
}

#[derive(Clone, Debug, Default)]
struct UsbDeviceInfo {
    device_id: i32,
    vendor_id: u16,
    product_id: u16,
    product_name: String,
    manufacturer_name: String,
    has_bulk_pair: bool,
    model: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct BtDeviceInfo {
    name: String,
    address: String,
}

pub struct AndroidShell {
    inner: StencilApp,
    activity: usize,
    model: String,
    force: u32,
    speed: u32,
    refreshed_once: bool,

    usb_host_supported: bool,
    usb_devices: Vec<UsbDeviceInfo>,
    usb_selected: Option<i32>,
    usb_error: Option<String>,

    bt_permission: bool,
    bt_available: bool,
    bt_enabled: bool,
    bt_devices: Vec<BtDeviceInfo>,
    bt_selected: Option<String>,
    bt_error: Option<String>,

    preview: Option<String>,
    preview_error: Option<String>,
    state: Arc<Mutex<JobState>>,
}

impl AndroidShell {
    pub fn new(inner: StencilApp, activity: usize) -> Self {
        let model = if inner.send.model.is_empty() {
            "cameo-4".to_string()
        } else {
            inner.send.model.to_string()
        };
        let force = u32::from(inner.send.pressure_override).max(1);
        let speed = u32::from(inner.send.speed_override).max(1);
        Self {
            inner,
            activity,
            model,
            force,
            speed,
            refreshed_once: false,
            usb_host_supported: false,
            usb_devices: Vec::new(),
            usb_selected: None,
            usb_error: None,
            bt_permission: false,
            bt_available: false,
            bt_enabled: false,
            bt_devices: Vec::new(),
            bt_selected: None,
            bt_error: None,
            preview: None,
            preview_error: None,
            state: Arc::new(Mutex::new(JobState::default())),
        }
    }

    fn settings(&self) -> CutSettings {
        let send = &self.inner.send;
        let order = machine::CutOrder::parse(&send.order).unwrap_or_default();
        CutSettings {
            force: self.force,
            speed: self.speed,
            mat: self.inner.mat,
            depth: send.set_blade_depth.then_some(send.blade_depth),
            tool: send.tool,
            draw: send.draw,
            holder: send.holder,
            passes: send.passes,
            mirror: send.mirror,
            order,
            interior_first: send.interior_first,
            overcut_mm: send.overcut_mm,
            weld: send.weld,
            track_enhancing: send.track_enhancing,
        }
    }

    fn build_job(&self) -> Result<(machine::Capabilities, machine::CutJob), String> {
        let caps = machine::DeviceRegistry::builtin()
            .by_id(&self.model)
            .cloned()
            .ok_or_else(|| format!("Unknown cutter model '{}'", self.model))?;
        let job = job::build_job(&self.inner.engine.doc, &self.settings())?;
        Ok((caps, job))
    }

    fn is_running(&self) -> bool {
        self.state
            .lock()
            .ok()
            .is_some_and(|state| matches!(state.phase, JobPhase::Running(_)))
    }

    fn set_error(&mut self, message: String) {
        if let Ok(mut state) = self.state.lock() {
            state.phase = JobPhase::Error(message);
        }
    }

    fn refresh_usb(&mut self) {
        self.usb_error = None;
        let json = match jni_bridge::usb_list_json(self.activity) {
            Ok(json) => json,
            Err(err) => {
                self.usb_error = Some(err);
                return;
            }
        };
        let value: serde_json::Value = match serde_json::from_str(&json) {
            Ok(value) => value,
            Err(err) => {
                self.usb_error = Some(format!("USB list response parse: {err}"));
                return;
            }
        };
        let error = value.get("error").and_then(|v| v.as_str()).unwrap_or("");
        if !error.is_empty() {
            self.usb_error = Some(error.to_string());
        }
        self.usb_host_supported = value.get("supported").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut devices = Vec::new();
        if let Some(items) = value.get("devices").and_then(|v| v.as_array()) {
            let registry = machine::DeviceRegistry::builtin();
            for item in items {
                let vendor_id = item.get("vendorId").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                let product_id = item.get("productId").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                let model = registry.by_usb(vendor_id, product_id).map(|caps| caps.id.clone());
                devices.push(UsbDeviceInfo {
                    device_id: item.get("deviceId").and_then(|v| v.as_i64()).unwrap_or(-1) as i32,
                    vendor_id,
                    product_id,
                    product_name: item
                        .get("productName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    manufacturer_name: item
                        .get("manufacturerName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    has_bulk_pair: item.get("hasBulkPair").and_then(|v| v.as_bool()).unwrap_or(false),
                    model,
                });
            }
        }
        let current_valid = self
            .usb_selected
            .is_some_and(|id| devices.iter().any(|device| device.device_id == id));
        if !current_valid {
            self.usb_selected = devices
                .iter()
                .find(|device| device.has_bulk_pair && device.model.is_some())
                .or_else(|| devices.iter().find(|device| device.has_bulk_pair))
                .map(|device| device.device_id);
        }
        if let Some(selected) = self
            .usb_selected
            .and_then(|id| devices.iter().find(|device| device.device_id == id))
        {
            if let Some(model) = &selected.model {
                self.model = model.clone();
            }
        }
        self.usb_devices = devices;
    }

    fn refresh_bt(&mut self) {
        self.bt_error = None;
        let json = match jni_bridge::bt_list_json(self.activity) {
            Ok(json) => json,
            Err(err) => {
                self.bt_error = Some(err);
                return;
            }
        };
        let value: serde_json::Value = match serde_json::from_str(&json) {
            Ok(value) => value,
            Err(err) => {
                self.bt_error = Some(format!("Bluetooth list response parse: {err}"));
                return;
            }
        };
        let error = value.get("error").and_then(|v| v.as_str()).unwrap_or("");
        if !error.is_empty() {
            self.bt_error = Some(error.to_string());
        }
        self.bt_permission = value.get("permission").and_then(|v| v.as_bool()).unwrap_or(false);
        self.bt_available = value.get("available").and_then(|v| v.as_bool()).unwrap_or(false);
        self.bt_enabled = value.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut devices = Vec::new();
        if let Some(items) = value.get("devices").and_then(|v| v.as_array()) {
            for item in items {
                let address = item.get("address").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if address.is_empty() {
                    continue;
                }
                devices.push(BtDeviceInfo {
                    name: item.get("name").and_then(|v| v.as_str()).unwrap_or("Bluetooth cutter").to_string(),
                    address,
                });
            }
        }
        let current_valid = self
            .bt_selected
            .as_deref()
            .is_some_and(|mac| devices.iter().any(|device| device.address == mac));
        if !current_valid {
            self.bt_selected = devices.first().map(|device| device.address.clone());
        }
        self.bt_devices = devices;
    }

    fn grant_bt(&mut self) {
        match jni_bridge::bt_request_connect_permission(self.activity) {
            Ok(()) => {
                self.bt_error = Some(
                    "Approve the Bluetooth permission dialog, then tap Refresh Bluetooth.".to_string(),
                );
            }
            Err(err) => self.bt_error = Some(err),
        }
    }

    fn dry_run(&mut self) {
        self.preview = None;
        self.preview_error = None;
        let (caps, job) = match self.build_job() {
            Ok(pair) => pair,
            Err(err) => {
                self.preview_error = Some(err);
                return;
            }
        };
        match machine::dry_run(&caps, &job) {
            Ok(program) => {
                let bytes = program.to_stream();
                self.preview = Some(format!(
                    "{} ({}) — {} bytes encoded\n{}",
                    caps.name,
                    caps.protocol.id(),
                    bytes.len(),
                    job::preview_bytes(&bytes)
                ));
            }
            Err(err) => self.preview_error = Some(err.to_string()),
        }
    }

    fn start_cut(&mut self, ctx: &egui::Context, target: Target) {
        if self.is_running() {
            return;
        }
        let (caps, job) = match self.build_job() {
            Ok(pair) => pair,
            Err(err) => {
                self.set_error(err);
                return;
            }
        };
        let label = match &target {
            Target::Usb(id) => format!("USB device {id}"),
            Target::Bluetooth(mac) => format!("Bluetooth {mac}"),
        };
        if let Ok(mut state) = self.state.lock() {
            state.events.clear();
            state.phase = JobPhase::Running(format!("Opening {label}..."));
        }
        let state = Arc::clone(&self.state);
        let activity = self.activity;
        let worker_ctx = ctx.clone();
        let hooks_ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("android-cutter".to_string())
            .spawn(move || {
                let hooks = ProgressHooks {
                    state: Arc::clone(&state),
                    ctx: hooks_ctx,
                };
                let outcome = run_cut(activity, &caps, &job, target, hooks);
                if let Ok(mut shared) = state.lock() {
                    match outcome {
                        Ok(report) => {
                            let firmware = report
                                .version
                                .as_deref()
                                .map(|version| format!(", firmware {version}"))
                                .unwrap_or_default();
                            let message = format!("Cut sent: {} bytes{firmware}", report.bytes);
                            shared.events.push(message.clone());
                            shared.phase = JobPhase::Done(message);
                        }
                        Err(err) => {
                            let message = format!("Cut failed: {err}");
                            shared.events.push(message.clone());
                            shared.phase = JobPhase::Error(message);
                        }
                    }
                    let excess = shared.events.len().saturating_sub(8);
                    if excess > 0 {
                        shared.events.drain(0..excess);
                    }
                }
                worker_ctx.request_repaint();
            });
        if let Err(err) = spawned {
            self.set_error(format!("Could not start cutter worker: {err}"));
        }
    }

    fn panel(&mut self, ctx: &egui::Context) {
        let snapshot = self.state.lock().ok().map(|state| state.clone()).unwrap_or_default();
        let running = matches!(snapshot.phase, JobPhase::Running(_));
        let usb_can_send = self
            .usb_devices
            .iter()
            .find(|device| Some(device.device_id) == self.usb_selected)
            .is_some_and(|device| device.has_bulk_pair);
        let bt_can_send = self.bt_selected.is_some();

        let mut want_refresh_usb = false;
        let mut want_refresh_bt = false;
        let mut want_grant_bt = false;
        let mut want_dry_run = false;
        let mut want_usb_select: Option<i32> = None;
        let mut want_bt_select: Option<String> = None;
        let mut want_model: Option<String> = None;
        let mut want_usb_send = false;
        let mut want_bt_send = false;

        egui::Window::new("Cut to Machine (USB / Bluetooth)")
            .default_pos([20.0, 72.0])
            .default_width(390.0)
            .resizable(true)
            .collapsible(true)
            .show(ctx, |ui| {
                ui.label("Cuts the current document with the Send tab's settings. craft-machine encodes GP-GL / HP-GL / DMPL / G-code; Android UsbManager bulkTransfer or BluetoothSocket SPP carries the bytes.");
                ui.separator();

                ui.horizontal(|ui| {
                    ui.label("Cutter model:");
                    ui.monospace(self.model.clone());
                });
                egui::ScrollArea::vertical().max_height(95.0).show(ui, |ui| {
                    let registry = machine::DeviceRegistry::builtin();
                    for caps in registry.machines() {
                        if matches!(
                            caps.protocol,
                            machine::ProtocolId::ExportOnly | machine::ProtocolId::Unsupported
                        ) {
                            continue;
                        }
                        let label = format!("{} ({})", caps.name, caps.id);
                        if ui.selectable_label(self.model == caps.id, label).clicked() {
                            want_model = Some(caps.id.clone());
                        }
                    }
                });

                ui.label(format!(
                    "Page {:.1} x {:.1} mm; blade/draw/pass/mirror follow the Send tab",
                    self.inner.engine.doc.board.width_mm, self.inner.engine.doc.board.height_mm
                ));
                ui.add(egui::Slider::new(&mut self.force, 1..=33).text("Force"));
                ui.add(egui::Slider::new(&mut self.speed, 1..=10).text("Speed"));

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!running, egui::Button::new("Dry run (encode preview)"))
                        .clicked()
                    {
                        want_dry_run = true;
                    }
                    if ui
                        .add_enabled(!running && usb_can_send, egui::Button::new("Cut via USB OTG"))
                        .clicked()
                    {
                        want_usb_send = true;
                    }
                    if ui
                        .add_enabled(!running && bt_can_send, egui::Button::new("Cut via Bluetooth SPP"))
                        .clicked()
                    {
                        want_bt_send = true;
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong("USB OTG");
                    if ui.button("Refresh USB").clicked() {
                        want_refresh_usb = true;
                    }
                });
                if !self.usb_host_supported {
                    ui.small("USB host (OTG) is not reported by this device; a USB OTG adapter may still work.");
                }
                if let Some(err) = &self.usb_error {
                    ui.colored_label(egui::Color32::from_rgb(230, 90, 80), err.as_str());
                }
                if self.usb_devices.is_empty() {
                    ui.small("No USB devices. Connect a cutter through a USB OTG adapter and tap Refresh USB.");
                } else {
                    egui::ScrollArea::vertical().max_height(105.0).show(ui, |ui| {
                        for device in &self.usb_devices {
                            let name = if device.product_name.is_empty() {
                                device.manufacturer_name.clone()
                            } else {
                                device.product_name.clone()
                            };
                            let name = if name.is_empty() {
                                "USB device".to_string()
                            } else {
                                name
                            };
                            let suffix = if !device.has_bulk_pair {
                                " — no bulk IN/OUT".to_string()
                            } else if let Some(model) = &device.model {
                                format!(" — {model}")
                            } else {
                                String::new()
                            };
                            let label = format!(
                                "{} {:04x}:{:04x}{}",
                                name, device.vendor_id, device.product_id, suffix
                            );
                            if ui
                                .selectable_label(self.usb_selected == Some(device.device_id), label)
                                .clicked()
                            {
                                want_usb_select = Some(device.device_id);
                            }
                        }
                    });
                }

                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong("Bluetooth SPP (RFCOMM)");
                    if ui.button("Refresh Bluetooth").clicked() {
                        want_refresh_bt = true;
                    }
                });
                if !self.bt_permission {
                    ui.small("BLUETOOTH_CONNECT permission is required to list bonded cutters.");
                    if ui.button("Grant Bluetooth permission").clicked() {
                        want_grant_bt = true;
                    }
                } else if !self.bt_available {
                    ui.small("No Bluetooth adapter on this device.");
                } else if !self.bt_enabled {
                    ui.small("Bluetooth is off. Turn it on in Android settings, then tap Refresh Bluetooth.");
                } else if self.bt_devices.is_empty() {
                    ui.small("No bonded Bluetooth devices. Pair the cutter in Android Settings first.");
                } else {
                    egui::ScrollArea::vertical().max_height(95.0).show(ui, |ui| {
                        for device in &self.bt_devices {
                            let label = format!("{} ({})", device.name, device.address);
                            if ui
                                .selectable_label(self.bt_selected.as_deref() == Some(device.address.as_str()), label)
                                .clicked()
                            {
                                want_bt_select = Some(device.address.clone());
                            }
                        }
                    });
                }
                if let Some(err) = &self.bt_error {
                    ui.small(err.as_str());
                }

                ui.separator();
                match &snapshot.phase {
                    JobPhase::Idle => {
                        ui.label("Idle. Choose a cutter and transport above.");
                    }
                    JobPhase::Running(message) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(message.as_str());
                        });
                    }
                    JobPhase::Done(message) => {
                        ui.colored_label(egui::Color32::from_rgb(90, 200, 110), message.as_str());
                    }
                    JobPhase::Error(message) => {
                        ui.colored_label(egui::Color32::from_rgb(230, 90, 80), message.as_str());
                    }
                }
                for event in snapshot.events.iter().rev().take(6) {
                    ui.small(event.as_str());
                }
                if let Some(err) = &self.preview_error {
                    ui.colored_label(egui::Color32::from_rgb(230, 90, 80), err.as_str());
                }
                if let Some(preview) = &self.preview {
                    ui.collapsing("Encoded program preview", |ui| {
                        ui.monospace(preview.as_str());
                    });
                }
            });

        if let Some(model) = want_model {
            self.model = model;
        }
        if want_refresh_usb {
            self.refresh_usb();
        }
        if want_refresh_bt {
            self.refresh_bt();
        }
        if want_grant_bt {
            self.grant_bt();
        }
        if let Some(device_id) = want_usb_select {
            self.usb_selected = Some(device_id);
            if let Some(model) = self
                .usb_devices
                .iter()
                .find(|device| device.device_id == device_id)
                .and_then(|device| device.model.clone())
            {
                self.model = model;
            }
        }
        if let Some(address) = want_bt_select {
            self.bt_selected = Some(address);
        }
        if want_dry_run {
            self.dry_run();
        }
        if want_usb_send {
            if let Some(device_id) = self.usb_selected {
                self.start_cut(ctx, Target::Usb(device_id));
            }
        }
        if want_bt_send {
            if let Some(address) = self.bt_selected.clone() {
                self.start_cut(ctx, Target::Bluetooth(address));
            }
        }
    }
}

impl eframe::App for AndroidShell {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.inner.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.inner.ui(ui, frame);
        let ctx = ui.ctx().clone();
        if !self.refreshed_once {
            self.refreshed_once = true;
            self.refresh_usb();
            self.refresh_bt();
        }
        if self.is_running() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        self.panel(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.inner.save(storage);
    }

    fn on_exit(&mut self) {
        self.inner.on_exit();
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.inner.raw_input_hook(ctx, raw_input);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.inner.clear_color(visuals)
    }
}

fn run_cut(
    activity: usize,
    caps: &machine::Capabilities,
    job: &machine::CutJob,
    target: Target,
    hooks: ProgressHooks,
) -> Result<machine::SendReport, machine::MachineError> {
    match target {
        Target::Usb(device_id) => {
            let transport = UsbTransport::open(activity, device_id, 30_000)?;
            send_over(caps, job, transport, hooks)
        }
        Target::Bluetooth(address) => {
            let transport = BtTransport::open(activity, &address, 20_000)?;
            send_over(caps, job, transport, hooks)
        }
    }
}

fn send_over<T: machine::Transport>(
    caps: &machine::Capabilities,
    job: &machine::CutJob,
    transport: T,
    mut hooks: ProgressHooks,
) -> Result<machine::SendReport, machine::MachineError> {
    let packet = machine::PacketTransport::new(transport, machine::AUTO_PACKET_BYTES);
    let mut driver = machine::MachineDriver::new(caps.clone(), Box::new(packet));
    let result = driver.send(job, &mut hooks);
    let _ = driver.close();
    result
}
