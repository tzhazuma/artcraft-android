# AniCraft on Android (arm64-v8a)

Overlay for `storytold/anicraft` pinned to **v0.3.0** (`e2e8a68d6791d088553fb295d6820f2eb72015b7`), compiled with the shared
`scripts/build-one-suite-app.py` pipeline (eframe + wgpu on GameActivity, `cargo-ndk` arm64-v8a,
64-bit / 16 KB zipaligned, debug-signed release APK) and published to
`tzhazuma/artcraft-android` release `v2026.12.26-upgrades` as
`anicraft-0.3.0-android-arm64.apk`. The overlay enables the upstream default features
`gpu-stage` (`anicraft-gpu`, wgpu) and `sound-output` (cpal 0.18, AAudio on Android).

## How it is built

The overlay compiles AniCraft 0.3.0's own egui shell (root package src/) as `libmain.so`; `src/android_entry.rs` is the `android_main` that builds eframe::NativeOptions with `android_app`, installs the CJK system font fallback and points HOME/XDG_* at `internal_data_path()`. The upstream `build.rs` is copied in to emit ANICRAFT_BUILT_VERSION / ANICRAFT_BUILD_SHA and the font tables; root include_str!/include_bytes! files (assets, docs, licenses, NOTICE, LICENSE-*) are symlinked next to the crate.

`Cargo.toml` declares the upstream root package's two default features for the overlay crate:

```toml
[features]
default = ["gpu-stage", "sound-output"]
gpu-stage = ["dep:anicraft-gpu"]
sound-output = ["dep:cpal"]
```

The copied upstream `build.rs` turns `CARGO_FEATURE_GPU_STAGE` / `CARGO_FEATURE_SOUND_OUTPUT` into
`cfg(gpu_stage)` / `cfg(sound_output)`. `gpu-stage` builds `crates/gpu` (`anicraft-gpu`) against the
same wgpu that eframe's `egui-wgpu` brings; at runtime `App::new` hands the window's
`wgpu_render_state` to `GpuStage`, which shares the device when its adapter supports the stage
shaders and otherwise opens its own wgpu device or falls back to the CPU oracle. The default
preference (`Prefs::default().stage_renderer`) is `StageRenderer::Gpu`. `sound-output` builds cpal
0.18, whose Android host is AAudio (`ndk` audio bindings + JNI); the shared driver supplies the
`libaaudio.so` linker stub and Android provides the real library at runtime (API 26+, overlay
minSdk 31). Because that stub is empty, rustc's `--as-needed` would drop it; the setup script also
patches the copied `build.rs` to emit `cargo:rustc-link-arg=-Wl,--no-as-needed` and
`cargo:rustc-link-arg=-laaudio` on Android, keeping `libaaudio.so` in `DT_NEEDED` so the system
library's AAudio symbols resolve when `libmain.so` loads. No Android permission is needed for
playback; the output stream opens on the first play.

The per-app configuration lives in `build-extra.json` (merged into the shared driver's `EXTRA`):

```json
{
  "crates_io_patches": [
    [
      "rfd",
      "../../ports/anicraft-android/upstream/rfd-android"
    ],
    [
      "arboard",
      "../../ports/anicraft-android/upstream/arboard-android"
    ]
  ],
  "setup_scripts": [
    "ports/anicraft-android/upstream/setup-anicraft-src.sh"
  ]
}
```

CI dispatch (GitHub Actions, `build-suite-latest.yml`):

```bash
gh workflow run build-suite-latest.yml -R tzhazuma/artcraft-android --ref main \
  -f app_filter="anicraft" -f release_tag="v2026.12.26-upgrades" \
  -f upstream_tags='{"anicraft":"e2e8a68d6791d088553fb295d6820f2eb72015b7"}'
```

Gradle project: `android/` (`applicationId`/`namespace` `ai.storyteller.anicraft`, `versionName` is
rewritten to the upstream workspace version by the driver). `MainActivity` is a minimal
`GameActivity` subclass; `libmain.so` is loaded through `android.app.lib_name=main`.

## Files

- `Cargo.toml` — `cdylib` crate `libmain` with the app's workspace dependencies and the `gpu-stage`
  / `sound-output` default features (optional `anicraft-gpu` and `cpal`).
- `src/` — the Android entry point (`android_main`) and the thin Shell around the upstream app.
- `build-extra.json` — crate patches / setup hook used by the shared driver.
- `upstream/rfd-android/` — no-op `rfd` 0.17 shim (sync and async dialogs) so craft-dialogs and
  desktop dialog call sites compile on Android.
- `upstream/arboard-android/` — no-op `arboard` 3.7 shim (empty clipboard).
- `upstream/setup-anicraft-src.sh` — copies upstream root `src/` into the crate (`main.rs` -> `lib.rs`),
  patches the two desktop-only eframe/glow spots, symlinks embedded root files and copies `build.rs`.
- `android/` — the Gradle project (same template as cadcraft/deckcraft/designcraft).

## Verification (run 51908414286, job 160487959025)

| check | result |
|---|---|
| upstream commit | `e2e8a68d6791d088553fb295d6820f2eb72015b7` (matches pinned SHA) |
| package (aapt2 badging) | `ai.storyteller.anicraft` |
| versionName / versionCode | `0.3.0` / `3000` |
| native-code | `arm64-v8a` |
| `lib/arm64-v8a/libmain.so` in APK | true (51857712 bytes) |
| `zipalign -c -P 16 4` | true |
| `llvm-readelf -h` machine | AArch64 |
| path strings in libmain.so | /Users/=0, /home/runner=1, /src/apps/=0 |
| cargo build (release, arm64-v8a) | 512 s |
| `gpu-stage` compiled | `Compiling anicraft-gpu v0.3.0` (+ `wgpu v30.0.1`); 149 `wgpu` strings in libmain.so |
| `sound-output` compiled | `Compiling cpal v0.18.2` (+ `ndk v0.9.0`, `jni v0.22.4`); 22 `U AAudio*` dynsyms; `DT_NEEDED libaaudio.so` with `BIND_NOW` |
| APK size / sha256 | 48072220 bytes / `efa6bbdef408da4db734f6be8cfc1916d822dbcf32089ce962886993c76fabe5` |

## Known Android UI gaps

- Not device-tested in this run: the APK is verified statically (aapt2 badging, zipalign -P 16, llvm-readelf AArch64, libmain.so present); no emulator/phone run or screenshot was taken.
- Desktop-shaped UI: the layout is designed for >=900 pt wide windows and mouse/hover input; it starts on a phone but needs a touch rework (collapsible panels, larger hit targets, on-screen controls).
- File pickers: rfd is replaced by a no-op Android shim (`upstream/rfd-android`), so Open/Save menus answer cancelled. Real picking needs the Storage Access Framework (as cadcraft's MainActivity/saf.rs does).
- Clipboard: cross-app clipboard is not wired (egui's in-app clipboard still works); system clipboard reads/writes are no-ops or unavailable.
- Icons: the launcher mipmaps are the cadcraft template icons; upstream app-icon PNGs have not been converted yet.
- Sound output now uses cpal 0.18's AAudio backend (opened on first playback); not yet verified on a device/emulator, so a device without a usable AAudio route still shows the upstream "no sound output" status rather than crashing.
- GPU stage now runs `anicraft-gpu` on wgpu (sharing the window's device when supported); not yet verified on a device/emulator. On adapters that lack compute shaders or fail the stage self-test, `GpuStage` falls back to the CPU oracle as on desktop.
- The upstream root `src/` is compiled into this crate by `upstream/setup-anicraft-src.sh` (main.rs -> lib.rs); `app.rs` on_exit and `startup.rs` Renderer::Glow are patched for Android's no-glow eframe build.
- Updates (craft-update), the live control port / MCP server and the desktop CLI flags are compiled but not started on Android.

## Release

- release: https://github.com/tzhazuma/artcraft-android/releases/tag/v2026.12.26-upgrades
- asset: https://github.com/tzhazuma/artcraft-android/releases/download/v2026.12.26-upgrades/anicraft-0.3.0-android-arm64.apk
