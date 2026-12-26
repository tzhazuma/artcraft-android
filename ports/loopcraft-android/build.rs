//! Android link step for LoopCraft: keep the AAudio system library in `DT_NEEDED`.
//!
//! cpal's Android host is AAudio (`ndk::audio`), whose calls are undefined symbols in the cdylib.
//! The shared build driver links an empty `libaaudio.so` stub from a `-L` directory (NDK r28 has no
//! stub for API 31); with rustc's `--as-needed`, that empty library would be dropped and the
//! system `/system/lib64/libaaudio.so` never loaded when `libmain.so` is dlopened. Forcing
//! `--no-as-needed` plus `-laaudio` here keeps `libaaudio.so` as a DT_NEEDED entry so the symbols
//! resolve against the device's real AAudio at runtime.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-link-arg=-Wl,--no-as-needed");
        println!("cargo:rustc-link-arg=-laaudio");
    }
}
