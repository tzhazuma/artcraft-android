#!/bin/bash
# Prepare the AniCraft overlay crate from the upstream clone.
#
# AniCraft 0.3.0 keeps its whole egui shell in the root package's src/ (no apps/ or ui-egui
# crate), so the Android overlay compiles that same source tree as its own cdylib:
#   1. copy upstream src/ into apps/anicraft-android/src/ and turn main.rs into lib.rs;
#   2. patch the two desktop-only spots that cannot compile without eframe's `glow` feature
#      (app::on_exit's `Option<&glow::Context>` parameter, startup::Attempt::options' Renderer::Glow);
#   3. symlink the repository-root files the source embeds with include_str!/include_bytes!
#      (assets/, docs/, licenses/, NOTICE, LICENSE-*);
#   4. copy build.rs (it emits ANICRAFT_BUILT_VERSION / ANICRAFT_BUILD_SHA and the font tables).
#
# Idempotent. Run after the overlay is rsynced into the clone:
#   ports/anicraft-android/upstream/setup-anicraft-src.sh <clone-dir>
set -euo pipefail

CLONE="${1:?usage: setup-anicraft-src.sh <upstream clone>}"
DEST="$CLONE/apps/anicraft-android"
SRC="$CLONE/src"
[ -f "$SRC/main.rs" ] || { echo "FAIL: no $SRC/main.rs" >&2; exit 2; }
[ -d "$DEST" ] || { echo "FAIL: overlay not copied to $DEST" >&2; exit 2; }

# 1. Upstream app modules at the crate root (crate:: paths stay valid), main.rs -> lib.rs.
cp -R "$SRC"/. "$DEST/src/"
mv "$DEST/src/main.rs" "$DEST/src/lib.rs"

/usr/bin/python3 - "$DEST/src" <<'PY'
import pathlib, sys
src = pathlib.Path(sys.argv[1])

lib = src / "lib.rs"
text = lib.read_text(encoding="utf-8")
if "#![cfg(target_os = \"android\")]" not in text:
    text = "#![cfg(target_os = \"android\")]\n" + text
if "mod android_entry;" not in text:
    if not text.endswith("\n"):
        text += "\n"
    text += "\nmod android_entry;\n"
lib.write_text(text, encoding="utf-8", newline="\n")

app = src / "app.rs"
at = app.read_text(encoding="utf-8")
old = "fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {"
if old in at:
    app.write_text(at.replace(old, "fn on_exit(&mut self) {", 1), encoding="utf-8", newline="\n")
    print("patched app.rs on_exit (no glow feature on Android)")
elif "fn on_exit(&mut self) {" not in at:
    raise SystemExit("FAIL: app.rs on_exit anchor not found")

startup = src / "startup.rs"
st = startup.read_text(encoding="utf-8")
old = ("        if self.backend == WindowBackend::OpenGl {\n"
       "            base.renderer = eframe::Renderer::Glow;\n"
       "            return base;\n"
       "        }\n")
if old in st:
    startup.write_text(st.replace(old, "#[cfg(not(target_os = \"android\"))]\n" + old, 1), encoding="utf-8", newline="\n")
    print("patched startup.rs Renderer::Glow (no glow feature on Android)")
elif "#[cfg(not(target_os = \"android\"))]\n" + old not in st:
    raise SystemExit("FAIL: startup.rs Glow anchor not found")
PY

# 3. Repository-root files the copied sources embed relatively (`include_str!("../assets/...")`).
for entry in assets docs licenses NOTICE LICENSE-MIT LICENSE-APACHE; do
    if [ -e "$CLONE/$entry" ]; then
        ln -sfn "../../../$entry" "$DEST/$entry"
    fi
done

# 4. The upstream build script: version env vars, feature cfgs and the font tables.
cp "$CLONE/build.rs" "$DEST/build.rs"
echo "anicraft overlay sources prepared in $DEST"
