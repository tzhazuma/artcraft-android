# AniCraft on Android (arm64-v8a)

Overlay for `storytold/anicraft` pinned to **v0.3.0** (`e2e8a68d6791d088553fb295d6820f2eb72015b7`), compiled with the shared
`scripts/build-one-suite-app.py` pipeline (eframe + wgpu on GameActivity, `cargo-ndk` arm64-v8a,
64-bit / 16 KB zipaligned, debug-signed release APK) and published to
`tzhazuma/artcraft-android` release `v2026.12.25-candidates` as
`anicraft-0.3.0-android-arm64.apk`.

## How it is built

The overlay compiles AniCraft 0.3.0's own egui shell (root package src/) as `libmain.so`; `src/android_entry.rs` is the `android_main` that builds eframe::NativeOptions with `android_app`, installs the CJK system font fallback and points HOME/XDG_* at `internal_data_path()`. The upstream `build.rs` is copied in to emit ANICRAFT_BUILT_VERSION / ANICRAFT_BUILD_SHA and the font tables; root include_str!/include_bytes! files (assets, docs, licenses, NOTICE, LICENSE-*) are symlinked next to the crate.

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
  -f app_filter="anicraft" -f release_tag="v2026.12.25-candidates" \
  -f upstream_tags='{"anicraft":"e2e8a68d6791d088553fb295d6820f2eb72015b7"}'
```

Gradle project: `android/` (`applicationId`/`namespace` `ai.storyteller.anicraft`, `versionName` is
rewritten to the upstream workspace version by the driver). `MainActivity` is a minimal
`GameActivity` subclass; `libmain.so` is loaded through `android.app.lib_name=main`.

## Files

- `Cargo.toml` — `cdylib` crate `libmain` with the app's workspace dependencies.
- `src/` — the Android entry point (`android_main`) and the thin Shell around the upstream app.
- `build-extra.json` — crate patches / setup hook used by the shared driver.
- `upstream/rfd-android/` — no-op `rfd` 0.17 shim (sync and async dialogs) so craft-dialogs and
  desktop dialog call sites compile on Android.
- `upstream/arboard-android/` — no-op `arboard` 3.7 shim (empty clipboard).
- `upstream/setup-anicraft-src.sh` — copies upstream root `src/` into the crate (`main.rs` -> `lib.rs`),
  patches the two desktop-only eframe/glow spots, symlinks embedded root files and copies `build.rs`.
- `android/` — the Gradle project (same template as cadcraft/deckcraft/designcraft).

## Verification (run 51761528126, job 160017870502)

| check | result |
|---|---|
| upstream commit | `e2e8a68d6791d088553fb295d6820f2eb72015b7` (matches pinned SHA) |
| package (aapt2 badging) | `ai.storyteller.anicraft` |
| versionName / versionCode | `0.3.0` / `3000` |
| native-code | `arm64-v8a` |
| `lib/arm64-v8a/libmain.so` in APK | true (51182120 bytes) |
| `zipalign -c -P 16 4` | true |
| `llvm-readelf -h` machine | AArch64 |
| path strings in libmain.so | /Users/=0, /home/runner=1, /src/apps/=0 |
| cargo build (release, arm64-v8a) | 389 s |

## Known Android UI gaps

- Not device-tested in this run: the APK is verified statically (aapt2 badging, zipalign -P 16, llvm-readelf AArch64, libmain.so present); no emulator/phone run or screenshot was taken.
- Desktop-shaped UI: the layout is designed for >=900 pt wide windows and mouse/hover input; it starts on a phone but needs a touch rework (collapsible panels, larger hit targets, on-screen controls).
- File pickers: rfd is replaced by a no-op Android shim (`upstream/rfd-android`), so Open/Save menus answer cancelled. Real picking needs the Storage Access Framework (as cadcraft's MainActivity/saf.rs does).
- Clipboard: cross-app clipboard is not wired (egui's in-app clipboard still works); system clipboard reads/writes are no-ops or unavailable.
- Icons: the launcher mipmaps are the cadcraft template icons; upstream app-icon PNGs have not been converted yet.
- Sound output is off (`sound-output` feature / cpal not built: cpal has no Android audio backend here); playback is silent.
- GPU stage renderer (anicraft-gpu) is off (`gpu-stage` feature off): the stage draws with the CPU oracle renderer, as the web build does.
- The upstream root `src/` is compiled into this crate by `upstream/setup-anicraft-src.sh` (main.rs -> lib.rs); `app.rs` on_exit and `startup.rs` Renderer::Glow are patched for Android's no-glow eframe build.
- Updates (craft-update), the live control port / MCP server and the desktop CLI flags are compiled but not started on Android.

## Release

- release: https://github.com/tzhazuma/artcraft-android/releases/tag/v2026.12.25-candidates
- asset: https://github.com/tzhazuma/artcraft-android/releases/download/v2026.12.25-candidates/anicraft-0.3.0-android-arm64.apk
