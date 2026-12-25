//! StencilCraft on Android — GameActivity + eframe/wgpu, reusing the desktop app's own UI.
//!
//! `upstream.patch` turns `apps/stencilcraft` into a library and adds `android_run` beside its
//! desktop `main`: the same `StencilApp`, Craft framework runtime, fonts and menus, started from
//! eframe's GameActivity backend instead of a desktop window. This crate is only the entry symbol
//! the Android loader looks up.
#![cfg(target_os = "android")]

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
        "stencilcraft-android: starting (StencilCraft {})",
        env!("CARGO_PKG_VERSION")
    );

    let data_dir = app.internal_data_path().or_else(|| app.external_data_path());
    if let Some(dir) = &data_dir {
        log::info!("stencilcraft-android: data dir {}", dir.display());
        std::fs::create_dir_all(dir).ok();
    }

    if let Err(e) = stencilcraft::android_run(app, data_dir) {
        log::error!("stencilcraft-android: eframe exited: {e}");
    }
}
