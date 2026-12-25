# MaterialCraft on Android (arm64-v8a)

Overlay for `storytold/materialcraft` pinned to **v0.5.0** (`c913d46dd0d04061be13b885212dc366e6a89123`), compiled with the shared
`scripts/build-one-suite-app.py` pipeline (eframe + wgpu on GameActivity, `cargo-ndk` arm64-v8a,
64-bit / 16 KB zipaligned, debug-signed release APK) and published to
`tzhazuma/artcraft-android` release `v2026.12.25-candidates` as
`materialcraft-0.5.0-android-arm64.apk`.

## How it is built

The overlay depends on `materialcraft-ui-egui` and `materialcraft-engine` directly; `src/lib.rs` creates `MaterialCraftApp::new(cc, materialcraft_engine::new_session(), StartOptions::default())`, sets build_version/build_commit, and wraps it in a thin `eframe::App` Shell that appends the system CJK font after the first UI pass. `craftlibs_clipboard_android: true` patches craft-platform's clipboard backend for Android (as pdfcraft does).

The per-app configuration lives in `build-extra.json` (merged into the shared driver's `EXTRA`):

```json
{
  "crates_io_patches": [
    [
      "rfd",
      "../../ports/materialcraft-android/upstream/rfd-android"
    ]
  ],
  "craftlibs_clipboard_android": true
}
```

CI dispatch (GitHub Actions, `build-suite-latest.yml`):

```bash
gh workflow run build-suite-latest.yml -R tzhazuma/artcraft-android --ref main \
  -f app_filter="materialcraft" -f release_tag="v2026.12.25-candidates" \
  -f upstream_tags='{"materialcraft":"c913d46dd0d04061be13b885212dc366e6a89123"}'
```

Gradle project: `android/` (`applicationId`/`namespace` `ai.storyteller.materialcraft`, `versionName` is
rewritten to the upstream workspace version by the driver). `MainActivity` is a minimal
`GameActivity` subclass; `libmain.so` is loaded through `android.app.lib_name=main`.

## Files

- `Cargo.toml` — `cdylib` crate `libmain` with the app's workspace dependencies.
- `src/` — the Android entry point (`android_main`) and the thin Shell around the upstream app.
- `build-extra.json` — crate patches / setup hook used by the shared driver.
- `upstream/rfd-android/` — no-op `rfd` 0.17 shim (sync and async dialogs) so craft-dialogs and
  desktop dialog call sites compile on Android.
- `android/` — the Gradle project (same template as cadcraft/deckcraft/designcraft).

## Verification (run 51759367751, job 160010914552)

| check | result |
|---|---|
| upstream commit | `c913d46dd0d04061be13b885212dc366e6a89123` (matches pinned SHA) |
| package (aapt2 badging) | `ai.storyteller.materialcraft` |
| versionName / versionCode | `0.5.0` / `5000` |
| native-code | `arm64-v8a` |
| `lib/arm64-v8a/libmain.so` in APK | true (129332512 bytes) |
| `zipalign -c -P 16 4` | true |
| `llvm-readelf -h` machine | AArch64 |
| path strings in libmain.so | /Users/=0, /home/runner=1, /src/apps/=0 |
| cargo build (release, arm64-v8a) | 842 s |

## Known Android UI gaps

- Not device-tested in this run: the APK is verified statically (aapt2 badging, zipalign -P 16, llvm-readelf AArch64, libmain.so present); no emulator/phone run or screenshot was taken.
- Desktop-shaped UI: the layout is designed for >=900 pt wide windows and mouse/hover input; it starts on a phone but needs a touch rework (collapsible panels, larger hit targets, on-screen controls).
- File pickers: rfd is replaced by a no-op Android shim (`upstream/rfd-android`), so Open/Save menus answer cancelled. Real picking needs the Storage Access Framework (as cadcraft's MainActivity/saf.rs does).
- Clipboard: cross-app clipboard is not wired (egui's in-app clipboard still works); system clipboard reads/writes are no-ops or unavailable.
- Icons: the launcher mipmaps are the cadcraft template icons; upstream app-icon PNGs have not been converted yet.
- Nightly profiles, the control server / agents and the Windows update helper are not wired; MaterialCraftApp::new runs with StartOptions::default() (no window frame decision, settings in the platform folder derived from HOME).
- Update checks are disabled (`set_startup_update_check(false)`).
- craft-platform's clipboard backend is patched for Android by the shared `craftlibs_clipboard_android` step (no-op SystemClipboard); in-app copy/paste works.

## Release

- release: https://github.com/tzhazuma/artcraft-android/releases/tag/v2026.12.25-candidates
- asset: https://github.com/tzhazuma/artcraft-android/releases/download/v2026.12.25-candidates/materialcraft-0.5.0-android-arm64.apk
