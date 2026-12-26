//! StencilCraft on Android — GameActivity + eframe/wgpu, reusing the desktop app's own UI.
//!
//! `upstream.patch` turns `apps/stencilcraft` into a library, adds `android_run_with` beside its
//! desktop `main`, and keeps the same `StencilApp`, Craft framework runtime, fonts and menus.
//! This crate wraps that app in [`shell::AndroidShell`], which adds a "Cut to Machine (USB /
//! Bluetooth)" window. The window turns the current document + Send settings into a
//! `craft_machine::CutJob`, encodes it with upstream `craft-machine` protocols (GP-GL / HP-GL /
//! DMPL / G-code), and sends it over Android-specific transports:
//!
//! * **USB OTG**: `UsbBridge.java` (`UsbManager` permission + `UsbDeviceConnection.bulkTransfer`)
//!   wrapped as a `craft_machine::Transport` by `src/transport.rs`.
//! * **Bluetooth SPP**: `BtBridge.java` (`BluetoothSocket` RFCOMM) wrapped as a
//!   `craft_machine::Transport` by `src/transport.rs`.
//!
//! Upstream `nusb` (no Android backend) and `bluer` (BlueZ D-Bus, Linux only) stay off.
#![cfg(target_os = "android")]

mod jni_bridge;
mod job;
mod shell;
mod transport;

use winit::platform::android::activity::AndroidApp;

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("StencilCraft"),
    );
    log::info!(
        "stencilcraft-android: starting (StencilCraft {}) with USB OTG + Bluetooth SPP cutting",
        env!("CARGO_PKG_VERSION")
    );

    let data_dir = app.internal_data_path().or_else(|| app.external_data_path());
    if let Some(dir) = &data_dir {
        log::info!("stencilcraft-android: data dir {}", dir.display());
        std::fs::create_dir_all(dir).ok();
    }

    let activity = app.activity_as_ptr() as usize;
    let wrap = move |inner: stencilcraft::StencilApp| -> Box<dyn eframe::App> {
        Box::new(shell::AndroidShell::new(inner, activity))
    };
    if let Err(e) = stencilcraft::android_run_with(app, data_dir, wrap) {
        log::error!("stencilcraft-android: eframe exited: {e}");
    }
}
