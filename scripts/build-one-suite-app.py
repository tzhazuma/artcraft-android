#!/usr/bin/env python3
"""Build one ArtCraft suite app from its latest upstream release for Android arm64-v8a and
publish the APK into the shared suite release.

Runs entirely on a GitHub Actions runner (or any Linux host with gh, cargo-ndk, NDK 28, JDK 21 and
Gradle). The per-app choices live in scripts/suite-apps.json; the overrides below hold only the
upstream-source setup steps each overlay documents.

Usage:
  scripts/build-one-suite-app.py --app photocraft [--tag v0.24.6|latest]
      [--release-tag v2026.12.22] [--out-dir out] [--no-publish]
"""
import argparse
import glob
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time

try:
    import tomllib
except ModuleNotFoundError:  # pragma: no cover
    tomllib = None

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

EXTRA = {
    "designcraft": {
        "setup_scripts": ["ports/designcraft-android/upstream/setup-rfd-stub.sh"],
    },
    "solidcraft": {
        "setup_scripts": [
            "patches/solidcraft-android/upstream/setup-arboard-stub.sh",
            "patches/solidcraft-android/upstream/setup-android-activity-bigstack.sh",
        ],
        # Staged builds restore a cached CARGO_TARGET_DIR on a fresh clone: make the sources look
        # older than the restored artifacts so cargo reuses them instead of rebuilding everything.
        "touch_sources_old": True,
        # No DWARF line tables and no thin LTO for the release build, and fewer parallel rustc
        # jobs: the cold build of this engine (truck/cadmpeg/oxc/egui) was killed by the hosted
        # runner at ~60 min twice. The APK works the same; only backtraces lose file:line.
        "cargo_env": {
            "CARGO_PROFILE_RELEASE_DEBUG": "0",
            "CARGO_PROFILE_RELEASE_LTO": "false",
            "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16",
            "CARGO_PROFILE_RELEASE_STRIP": "symbols",
            "CARGO_PROFILE_DEV_DEBUG": "0",
            "CARGO_PROFILE_TEST_DEBUG": "0",
            "CARGO_INCREMENTAL": "0",
            "CARGO_BUILD_JOBS": "2",
        },
        # Added to every isolated `-p` batch: enables eframe/winit's android-game-activity feature
        # via feature unification (without it android-activity has no backend and fails E0583).
        "synthetic_members": [
            {"from": "ports/solidcraft-android/activity-shim", "dest": "apps/solidcraft-android-activity-shim"},
        ],
        "extra_stage_packages": ["solidcraft-android-activity-shim"],
        "replacements": [
            (
                "crates/script/Cargo.toml",
                "target.'cfg(not(any(all(target_os = \"windows\", target_arch = \"x86\"), target_os = \"freebsd\")))'.dependencies",
                "target.'cfg(not(any(all(target_os = \"windows\", target_arch = \"x86\"), target_os = \"freebsd\", target_os = \"android\")))'.dependencies",
            ),
            (
                "crates/script/src/ts/mod.rs",
                '#[cfg(not(any(all(target_os = "windows", target_arch = "x86"), target_os = "freebsd")))]\nmod run;\n#[cfg(any(all(target_os = "windows", target_arch = "x86"), target_os = "freebsd"))]',
                '#[cfg(not(any(all(target_os = "windows", target_arch = "x86"), target_os = "freebsd", target_os = "android")))]\nmod run;\n#[cfg(any(all(target_os = "windows", target_arch = "x86"), target_os = "freebsd", target_os = "android"))]',
            ),
        ],
    },
    "vectorcraft": {
        "setup_scripts": ["ports/designcraft-android/upstream/setup-rfd-stub.sh"],
        # nusb 0.2.9 has no Android backend (list_devices is cfg'd out), but vectorcraft-cut's
        # device.rs lists android beside linux/macos/windows for the USB cutter code. Dropping
        # android from those cfg lists sends Android to the crate's own "no USB on this system"
        # fallback (serial/network cutters still work via serialport).
        "replacements_all": [("crates/cut/src/device.rs", 'target_os = "android", ', "")],
    },
    "wordcraft": {
        "setup_scripts": ["ports/designcraft-android/upstream/setup-rfd-stub.sh"],
    },
    "soundcraft": {"root_patch": "patches/soundcraft-menu-bar.patch"},
    "cadcraft": {"root_patch": "patches/cadcraft-menu-bar.patch"},
    "mailcraft": {
        "setup_scripts": [
            "patches/mailcraft-android/upstream/setup-tls-android.sh",
            "patches/mailcraft-android/upstream/setup-winit-ime.sh",
        ],
    },
    "pdfcraft": {"printcraft": True, "craftlibs_clipboard_android": True},
    "photocraft": {
        "crates_io_patches": [("trash", "../../patches/suite-stubs/trash-android")],
        "setup_scripts": ["ports/designcraft-android/upstream/setup-rfd-stub.sh"],
    },
}

WARNINGS = []


def log(msg):
    print(f"[build-one] {msg}", flush=True)


def warn(msg):
    WARNINGS.append(msg)
    log(f"WARNING: {msg}")


def run(cmd, cwd=None, env=None, log_path=None, check=False, echo=False):
    """Run a command, capturing output to log_path when given. Returns CompletedProcess with
    stdout as text."""
    is_shell = isinstance(cmd, str)
    printable = cmd if is_shell else " ".join(cmd)
    log(f"$ {printable}" + (f"  (cwd={cwd})" if cwd and cwd != os.getcwd() else ""))
    if log_path:
        os.makedirs(os.path.dirname(os.path.abspath(log_path)), exist_ok=True)
        with open(log_path, "ab") as lf:
            lf.write(f"\n===== $ {printable} (cwd={cwd}) =====\n".encode())
            lf.flush()
            proc = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT, shell=is_shell)
            lf.write(proc.stdout)
            lf.flush()
        out = proc.stdout.decode(errors="replace")
        if echo:
            print(out[-4000:], flush=True)
        proc = subprocess.CompletedProcess(cmd, proc.returncode, out, "")
    else:
        proc = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, shell=is_shell)
        proc.stdout = proc.stdout.decode(errors="replace")
        proc.stderr = ""
        if echo:
            print(proc.stdout[-4000:], flush=True)
    if check and proc.returncode != 0:
        tail = "\n".join(proc.stdout.splitlines()[-80:])
        raise RuntimeError(f"command failed (rc={proc.returncode}): {printable}\n{tail}")
    return proc


def gh_retry(args, retries=6):
    last = None
    for i in range(retries):
        r = subprocess.run(["gh", *args], capture_output=True, text=True)
        if r.returncode == 0:
            return r.stdout
        last = r.stderr or r.stdout
        time.sleep(2 + i * 2)
    raise RuntimeError(f"gh {' '.join(args)} failed: {last[:400]}")


def resolve_tag(repo, tag):
    if tag and tag not in ("latest", "auto"):
        return tag
    out = gh_retry(["api", f"repos/{repo}/releases/latest", "--jq", ".tag_name"])
    tag = out.strip()
    if not tag:
        raise RuntimeError(f"could not resolve latest release for {repo}")
    return tag


def read_toml(path):
    with open(path, "rb") as f:
        return tomllib.load(f)


def patch_workspace_members(clone, pkg_dir):
    """Make sure apps/<pkg_dir> is a workspace member (and not excluded)."""
    cargo = os.path.join(clone, "Cargo.toml")
    text = open(cargo, encoding="utf-8").read()
    changed = False
    for m in list(re.finditer(r'(?m)^exclude\s*=\s*\[([^\]]*)\]', text)):
        items = [s.strip().strip('"\'') for s in m.group(1).split(",") if s.strip()]
        if f"apps/{pkg_dir}" in items:
            items = [i for i in items if i != f"apps/{pkg_dir}"]
            new = "exclude = [" + ", ".join(f'"{i}"' for i in items) + "]"
            text = text[:m.start()] + new + text[m.end():]
            changed = True
            log(f"removed apps/{pkg_dir} from workspace exclude")
            break
    m = re.search(r'(?m)^members\s*=\s*\[([^\]]*)\]', text)
    if not m:
        raise RuntimeError("no [workspace] members table in upstream Cargo.toml")
    items = [s.strip().strip('"\'') for s in m.group(1).split(",") if s.strip()]
    if not any(i in ("apps/*", f"apps/{pkg_dir}") for i in items):
        items.append(f"apps/{pkg_dir}")
        new = "members = [" + ", ".join(f'"{i}"' for i in items) + "]"
        text = text[:m.start()] + new + text[m.end():]
        changed = True
        log(f"added apps/{pkg_dir} to workspace members")
    if changed:
        open(cargo, "w", encoding="utf-8", newline="\n").write(text)


def apply_patch_file(clone, patch_path, label):
    """git apply first, then patch -p1 --fuzz=3. Returns (ok, how)."""
    if not os.path.isfile(patch_path):
        warn(f"{label}: patch file missing: {patch_path}")
        return False, "missing"
    r = run(["git", "apply", "--check", patch_path], cwd=clone)
    if r.returncode == 0:
        run(["git", "apply", patch_path], cwd=clone, check=True)
        log(f"{label}: applied with git apply")
        return True, "git apply"
    r2 = run(["patch", "-p1", "-f", "--fuzz=3", "--dry-run", "-i", patch_path], cwd=clone)
    if r2.returncode == 0:
        r3 = run(["patch", "-p1", "-f", "--fuzz=3", "-i", patch_path], cwd=clone)
        if r3.returncode == 0:
            log(f"{label}: applied with patch --fuzz=3")
            return True, "patch fuzz"
    warn(f"{label}: patch does not apply to this upstream (context drift): {os.path.basename(patch_path)}")
    return False, "failed"


def ensure_patch_table(cargo_path):
    text = open(cargo_path, encoding="utf-8").read()
    if "[patch.crates-io]" not in text:
        if not text.endswith("\n"):
            text += "\n"
        text += "\n[patch.crates-io]\n"
        open(cargo_path, "w", encoding="utf-8", newline="\n").write(text)
        log("created [patch.crates-io] table in root Cargo.toml")


def ensure_crates_io_patch(cargo_path, crate, rel_path):
    text = open(cargo_path, encoding="utf-8").read()
    line = f'{crate} = {{ path = "{rel_path}" }}'
    if re.search(r'(?m)^' + re.escape(crate) + r'\s*=\s*\{\s*path\s*=\s*"' + re.escape(rel_path), text):
        log(f"[patch.crates-io] {crate} already patched")
        return
    ensure_patch_table(cargo_path)
    text = open(cargo_path, encoding="utf-8").read()
    text = text.replace("[patch.crates-io]", "[patch.crates-io]\n" + line, 1)
    open(cargo_path, "w", encoding="utf-8", newline="\n").write(text)
    log(f"added [patch.crates-io] {line}")


ANDROID_CLIPBOARD_STUB = '''#[cfg(all(feature = "clipboard-system", target_os = "android"))]
pub struct SystemClipboard {
    unreadable: bool,
}

#[cfg(all(feature = "clipboard-system", target_os = "android"))]
impl SystemClipboard {
    /// A clipboard for Android: there is no cross-app clipboard integration in this build yet,
    /// so every read is empty and every write reports that the clipboard is unavailable.
    pub fn new() -> Self {
        Self { unreadable: true }
    }

    pub fn decoder(self, _decode: impl Fn(&[u8]) -> Option<ClipboardImage> + Send + 'static) -> Self {
        self
    }

    pub fn unreadable(&self) -> bool {
        self.unreadable
    }
}

#[cfg(all(feature = "clipboard-system", target_os = "android"))]
impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(feature = "clipboard-system", target_os = "android"))]
impl ClipboardBackend for SystemClipboard {
    fn write(&mut self, _flavors: &[Flavor]) -> Result<usize, ClipboardError> {
        Err(ClipboardError::Unavailable)
    }

    fn read(&mut self, _mimes: &[&str], _limit: u64) -> Result<Option<Flavor>, ClipboardError> {
        Ok(None)
    }

    fn read_image(&mut self, _limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
        Ok(None)
    }

    fn read_files(&mut self, _limit: usize) -> Result<Option<Vec<PathBuf>>, ClipboardError> {
        Ok(None)
    }

    fn has(&mut self, _mimes: &[&str]) -> bool {
        false
    }
}
'''


def patch_craftlibs_clipboard(clone, meta, fetch_log):
    """craft-libs `craft-platform`'s clipboard-system feature has no Android backend: its
    `offer/unix.rs` needs `wl_clipboard_rs` and arboard's Wayland/X11 formats, neither available
    on Android. Cargo does not let a `[patch]` override a git dependency easily, so fetch the git
    checkouts with `cargo fetch`, then edit the craft-platform source in cargo's checkout in
    place: gate the arboard/offer code off Android and append a compiling no-op SystemClipboard.
    """
    env = os.environ.copy()
    env["RUSTUP_TOOLCHAIN"] = "stable"
    log("craft-platform: cargo fetch (to materialise git checkouts)")
    r = run(["cargo", "fetch"], cwd=clone, env=env, log_path=fetch_log)
    if r.returncode != 0:
        warn(f"craft-platform: cargo fetch failed (rc={r.returncode}); clipboard patch skipped")
        meta["craftlibs_clipboard_patch"] = "fetch-failed"
        return
    cargo_home = os.environ.get("CARGO_HOME") or os.path.expanduser("~/.cargo")
    hits = glob.glob(os.path.join(cargo_home, "git", "checkouts", "*", "*", "crates", "platform", "src", "clipboard", "backend.rs"))
    patched = 0
    for backend in hits:
        src_dir = os.path.dirname(os.path.dirname(os.path.dirname(backend)))
        clip_rs = os.path.join(src_dir, "src", "clipboard.rs")
        text = open(backend, encoding="utf-8").read()
        if "pub struct SystemClipboard" not in text:
            continue
        if 'target_os = "android"' in text:
            log(f"craft-platform: already patched at {src_dir}")
            patched += 1
            continue
        anchor = '#[cfg(all(feature = "clipboard-system", not(target_arch = "wasm32")))]'
        n = text.count(anchor)
        if n == 0:
            warn(f"craft-platform: anchor not found in {backend}")
            continue
        text = text.replace(anchor, '#[cfg(all(feature = "clipboard-system", not(target_arch = "wasm32"), not(target_os = "android")))]')
        if not text.endswith("\n"):
            text += "\n"
        text += "\n// Android-port: a compiling no-op SystemClipboard (no cross-app clipboard on Android).\n" + ANDROID_CLIPBOARD_STUB
        open(backend, "w", encoding="utf-8", newline="\n").write(text)
        if os.path.isfile(clip_rs):
            ctext = open(clip_rs, encoding="utf-8").read()
            old_mod = '#[cfg(all(feature = "clipboard-system", not(target_arch = "wasm32")))]\nmod offer;'
            new_mod = '#[cfg(all(feature = "clipboard-system", not(target_arch = "wasm32"), not(target_os = "android")))]\nmod offer;'
            if old_mod in ctext:
                open(clip_rs, "w", encoding="utf-8", newline="\n").write(ctext.replace(old_mod, new_mod, 1))
            elif "not(target_os = \"android\")" not in ctext:
                warn(f"craft-platform: offer mod cfg anchor not found in {clip_rs}")
        patched += 1
        log(f"craft-platform: patched clipboard for Android in {src_dir} ({n} cfg gates + stub)")
    if patched == 0:
        warn("craft-platform: no craft-platform checkout found to patch")
        meta["craftlibs_clipboard_patch"] = "no-checkout"
    else:
        meta["craftlibs_clipboard_patch"] = f"patched x{patched}"


def setup_printcraft(clone, overlay, meta):
    """PrintCraft (catalog id pdfcraft): fd seam + rfd/arboard stubs + OCR path gate."""
    up = os.path.join(overlay, "upstream")
    ok, how = apply_patch_file(clone, os.path.join(up, "ui-egui.patch"), "printcraft ui-egui.patch")
    meta["printcraft_ui_patch"] = how
    if not ok:
        # Mechanical re-application on a newer upstream (README section 3.2): fd.rs + mod fd + rename.
        src = os.path.join(clone, "crates", "ui-egui", "src")
        fd_src = os.path.join(up, "crates", "ui-egui", "src", "fd.rs")
        if not os.path.isdir(src) or not os.path.isfile(fd_src):
            raise RuntimeError("printcraft: ui-egui src or fd.rs missing")
        shutil.copyfile(fd_src, os.path.join(src, "fd.rs"))
        lib_rs = os.path.join(src, "lib.rs")
        ltxt = open(lib_rs, encoding="utf-8").read()
        if "mod fd;" not in ltxt:
            if not ltxt.endswith("\n"):
                ltxt += "\n"
            ltxt += "\n/// File-dialog seam (Android SAF host or rfd on desktop).\npub mod fd;\n"
            open(lib_rs, "w", encoding="utf-8", newline="\n").write(ltxt)
        renamed = 0
        for dirpath, _, files in os.walk(src):
            for fn in files:
                if not fn.endswith(".rs"):
                    continue
                p = os.path.join(dirpath, fn)
                t = open(p, encoding="utf-8").read()
                n = t.count("rfd::AsyncFileDialog") + t.count("rfd::FileDialog")
                if n:
                    new = t.replace("rfd::AsyncFileDialog", "crate::fd::AsyncFileDialog").replace(
                        "rfd::FileDialog", "crate::fd::FileDialog")
                    renamed += n
                    open(p, "w", encoding="utf-8", newline="\n").write(new)
        log(f"printcraft: mechanically installed fd seam, renamed {renamed} rfd dialog call sites")
        meta["printcraft_ui_patch_mechanical_calls"] = renamed
        # rfd / arboard have no Android backend: use the suite's no-op stubs (same approach as
        # designcraft / solidcraft).
        root_cargo = os.path.join(clone, "Cargo.toml")
        ensure_crates_io_patch(root_cargo, "rfd", "../../ports/designcraft-android/upstream/rfd-android")
        ensure_crates_io_patch(root_cargo, "arboard", "../../patches/solidcraft-android/upstream/arboard-android")
    ocr_lib = os.path.join(clone, "crates", "ocr", "src", "lib.rs")
    if os.path.isfile(ocr_lib):
        if "CARGO_MANIFEST_DIR" not in open(ocr_lib, encoding="utf-8").read():
            log("printcraft: crates/ocr no longer uses CARGO_MANIFEST_DIR; ocr.patch not needed")
            meta["printcraft_ocr_patch"] = "not needed"
        else:
            ok, how = apply_patch_file(clone, os.path.join(up, "ocr.patch"), "printcraft ocr.patch")
            meta["printcraft_ocr_patch"] = how
    else:
        meta["printcraft_ocr_patch"] = "crates/ocr absent"


def run_setup_scripts(clone, scripts, meta, setup_log):
    results = {}
    for rel in scripts:
        path = os.path.join(ROOT, rel)
        if not os.path.isfile(path):
            warn(f"setup script missing: {rel}")
            results[rel] = "missing"
            continue
        if rel.endswith("setup-rfd-stub.sh") or rel.endswith("setup-arboard-stub.sh"):
            ensure_patch_table(os.path.join(clone, "Cargo.toml"))
        log(f"running setup script {rel} {clone}")
        r = run(["bash", path, clone], cwd=ROOT, log_path=setup_log)
        if r.returncode == 0:
            results[rel] = "ok"
            log(f"setup script ok: {rel}")
        else:
            results[rel] = f"failed rc={r.returncode}"
            warn(f"setup script failed (non-fatal): {rel}: {r.stdout.strip()[-300:]}")
    meta["setup_scripts"] = results
    return results


def format_version_code(version):
    nums = [int(x) for x in re.findall(r"\d+", version)[:3]]
    while len(nums) < 3:
        nums.append(0)
    return nums[0] * 1000000 + nums[1] * 1000 + nums[2]


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def write_meta(out_dir, app_short, meta):
    meta["warnings"] = list(WARNINGS)
    path = os.path.join(out_dir, f"{app_short}-build.json")
    with open(path, "w", encoding="utf-8") as f:
        json.dump(meta, f, indent=2)
    return path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--app", required=True)
    ap.add_argument("--tag", default="latest", help="upstream release tag, or 'latest'")
    ap.add_argument("--release-tag", default=None)
    ap.add_argument("--out-dir", default="out")
    ap.add_argument("--no-publish", action="store_true")
    ap.add_argument("--check-only", action="store_true", help="run cargo check (dev, fast) and stop; no APK/publish")
    ap.add_argument("--only-packages", default="", help="comma-separated cargo packages to build as a stage; stop after cargo, no APK/publish")
    args = ap.parse_args()

    manifest = json.load(open(os.path.join(ROOT, "scripts", "suite-apps.json"), encoding="utf-8"))
    apps = {a["app"]: a for a in manifest["apps"]}
    if args.app not in apps:
        raise SystemExit(f"unknown app {args.app}; known: {sorted(apps)}")
    cfg = apps[args.app]
    extra = dict(EXTRA.get(args.app, {}))
    oe_path = os.path.join(ROOT, cfg["overlay"], "build-extra.json")
    if os.path.isfile(oe_path):
        with open(oe_path, encoding="utf-8") as fh:
            oe = json.load(fh)
        for k, v in oe.items():
            if k == "cargo_env" and isinstance(v, dict):
                merged_env = dict(extra.get("cargo_env", {}))
                merged_env.update(v)
                extra["cargo_env"] = merged_env
            else:
                extra[k] = v
        log(f"loaded overlay build-extra.json from {cfg['overlay']}")
    release_repo = os.environ.get("SUITE_RELEASE_REPO", manifest["release_repo"])
    release_tag = args.release_tag or manifest["release_tag"]
    out_dir = os.path.abspath(args.out_dir)
    os.makedirs(out_dir, exist_ok=True)
    app_short = args.app

    clone = os.path.join(ROOT, "src", cfg["clone"])
    overlay = os.path.join(ROOT, cfg["overlay"])
    pkg_dir = cfg["pkg_dir"]
    log(f"== {args.app}: upstream {cfg['repo']} overlay {cfg['overlay']} -> apps/{pkg_dir}")

    os.makedirs(os.path.join(ROOT, "src"), exist_ok=True)
    if os.path.isdir(clone):
        shutil.rmtree(clone)
    upstream_tag = resolve_tag(cfg["repo"], args.tag)
    log(f"upstream tag: {upstream_tag}")
    setup_log = os.path.join(out_dir, f"{app_short}-setup.log")
    if re.fullmatch(r"[0-9a-fA-F]{40}", upstream_tag):
        os.makedirs(clone, exist_ok=True)
        run(["git", "init"], cwd=clone, check=True, log_path=setup_log)
        run(["git", "remote", "add", "origin", f"https://github.com/{cfg['repo']}.git"], cwd=clone, check=True, log_path=setup_log)
        r_fetch = run(["git", "fetch", "--depth", "1", "origin", upstream_tag], cwd=clone, log_path=setup_log)
        if r_fetch.returncode != 0:
            run(["git", "fetch", "--depth", "1", "origin", "main"], cwd=clone, check=True, log_path=setup_log)
        run(["git", "checkout", "--detach", upstream_tag], cwd=clone, check=True, log_path=setup_log)
    else:
        run(["git", "clone", "--depth", "1", "--branch", upstream_tag,
             f"https://github.com/{cfg['repo']}.git", clone], check=True, log_path=setup_log)
    upstream_sha = run(["git", "-C", clone, "rev-parse", "HEAD"], check=True).stdout.strip()
    log(f"upstream commit: {upstream_sha}")

    root_toml = read_toml(os.path.join(clone, "Cargo.toml"))
    ws = root_toml.get("workspace", {})
    version = (ws.get("package") or {}).get("version") or (root_toml.get("package") or {}).get("version") or (upstream_tag.lstrip("v") if not re.fullmatch(r"[0-9a-fA-F]{40}", upstream_tag) else "0.0.0")
    log(f"upstream version: {version}")

    meta = {
        "catalogId": args.app,
        "upstreamRepo": cfg["repo"],
        "upstreamTag": upstream_tag,
        "upstreamCommit": upstream_sha,
        "version": version,
        "overlay": cfg["overlay"],
        "packageDir": pkg_dir,
        "cloneDir": f"src/{cfg['clone']}",
    }

    dest = os.path.join(clone, "apps", pkg_dir)
    if os.path.isdir(dest):
        shutil.rmtree(dest)
    os.makedirs(os.path.dirname(dest), exist_ok=True)
    run(["rsync", "-a", "--exclude", ".git", "--exclude", "target", "--exclude", "jniLibs",
         "--exclude", "upstream", "--exclude", "*.apk", overlay.rstrip("/") + "/", dest + "/"], check=True)

    patch_workspace_members(clone, pkg_dir)
    for sm in extra.get("synthetic_members", []):
        srcp = os.path.join(ROOT, sm["from"])
        dstp = os.path.join(clone, sm["dest"])
        if not os.path.isdir(srcp):
            raise RuntimeError(f"synthetic member source missing: {srcp}")
        if os.path.isdir(dstp):
            shutil.rmtree(dstp)
        shutil.copytree(srcp, dstp)
        log(f"synthetic workspace member copied: {sm['dest']} from {sm['from']}")
    os.environ["ARTCRAFT_HOME"] = ROOT

    if extra.get("root_patch"):
        ok, how = apply_patch_file(clone, os.path.join(ROOT, extra["root_patch"]), extra["root_patch"])
        meta["root_patch"] = how

    if extra.get("printcraft"):
        setup_printcraft(clone, overlay, meta)

    for crate_name, rel_path in extra.get("crates_io_patches", []):
        ensure_crates_io_patch(os.path.join(clone, "Cargo.toml"), crate_name, rel_path)

    if extra.get("setup_scripts"):
        run_setup_scripts(clone, extra["setup_scripts"], meta, setup_log)

    # Targeted upstream source edits that cannot be a patch file (context drifts between releases).
    repl_results = []
    for rel_path, old_text, new_text in extra.get("replacements", []):
        fpath = os.path.join(clone, rel_path)
        if not os.path.isfile(fpath):
            warn(f"replacement: file missing {rel_path}")
            repl_results.append(f"{rel_path}: missing")
            continue
        text = open(fpath, encoding="utf-8").read()
        if new_text in text:
            repl_results.append(f"{rel_path}: already applied")
            continue
        if old_text not in text:
            warn(f"replacement anchor not found in {rel_path} (upstream changed again)")
            repl_results.append(f"{rel_path}: anchor missing")
            continue
        open(fpath, "w", encoding="utf-8", newline="\n").write(text.replace(old_text, new_text, 1))
        log(f"replacement applied: {rel_path}")
        repl_results.append(f"{rel_path}: applied")
    for rel_path, old_text, new_text in extra.get("replacements_all", []):
        fpath = os.path.join(clone, rel_path)
        if not os.path.isfile(fpath):
            warn(f"replacement(all): file missing {rel_path}")
            repl_results.append(f"{rel_path}: missing")
            continue
        text = open(fpath, encoding="utf-8").read()
        count = text.count(old_text)
        if count == 0:
            warn(f"replacement(all) anchor not found in {rel_path} (upstream changed again)")
            repl_results.append(f"{rel_path}: anchor missing")
            continue
        open(fpath, "w", encoding="utf-8", newline="\n").write(text.replace(old_text, new_text))
        log(f"replacement applied to {rel_path} ({count} occurrences)")
        repl_results.append(f"{rel_path}: applied x{count}")
    if repl_results:
        meta["replacements"] = repl_results

    if extra.get("craftlibs_clipboard_android"):
        patch_craftlibs_clipboard(clone, meta, setup_log)

    if extra.get("touch_sources_old"):
        r = run(["bash", "-c", f"find {clone} -type f -print0 | xargs -0 -r touch -d '2020-01-01 00:00:00'"], check=False)
        if r.returncode != 0:
            warn("touch_sources_old: could not reset source mtimes")
        else:
            log("reset clone source mtimes to 2020-01-01 so restored cargo artifacts stay fresh")
    pkg_toml = read_toml(os.path.join(dest, "Cargo.toml"))
    pkg_name = pkg_toml["package"]["name"]
    meta["packageName"] = pkg_name
    log(f"crate package: {pkg_name}")

    root_text = open(os.path.join(clone, "Cargo.toml"), encoding="utf-8").read()
    rel_block = re.search(r"(?m)^\[profile\.release\]\s*$(.*?)(?=^\[|\Z)", root_text, re.S | re.M)
    profile_args = ["--release"]
    if rel_block and re.search(r"(?m)^\s*debug\s*=", rel_block.group(1)) and re.search(r"(?m)^\[profile\.dist\]", root_text):
        profile_args = ["--profile", "dist"]
    meta["profile"] = " ".join(profile_args)
    log(f"cargo profile: {profile_args}")

    cargo_log = os.path.join(out_dir, f"{app_short}-cargo.log")
    env = os.environ.copy()
    # Upstream rust-toolchain.toml files pin a toolchain without the Android rust-std target, so
    # build with the runner's stable (which has aarch64-linux-android installed).
    env["RUSTUP_TOOLCHAIN"] = "stable"
    # cpal on Android links -laaudio; NDK r28 ships the stub only for some API levels (not 31).
    # A stub with the right SONAME satisfies the link; on-device the system library is loaded.
    stub_dir = os.path.join(ROOT, ".linker-stubs", "aarch64-linux-android")
    os.makedirs(stub_dir, exist_ok=True)
    aaudio_stub = os.path.join(stub_dir, "libaaudio.so")
    if not os.path.isfile(aaudio_stub):
        ndk = env.get("ANDROID_NDK_HOME") or env.get("ANDROID_NDK_ROOT") or os.path.expanduser("~/android-sdk/ndk/28.2.13676358")
        clang = os.path.join(ndk, "toolchains", "llvm", "prebuilt", "linux-x86_64", "bin", "clang")
        if os.path.isfile(clang):
            rs = run([clang, "--target=aarch64-linux-android31", "-shared", "-x", "c", "/dev/null",
                      "-Wl,-soname,libaaudio.so", "-o", aaudio_stub])
            if rs.returncode != 0:
                warn("could not build libaaudio.so linker stub")
    env["RUSTFLAGS"] = (f"--remap-path-prefix={os.path.expanduser('~')}=/build --remap-path-prefix={clone}=/src"
                        f" -C link-arg=-L{stub_dir}")
    env.setdefault("CARGO_BUILD_JOBS", "4")
    for k, v in extra.get("cargo_env", {}).items():
        env[k] = v
    only_pkgs = [s.strip() for s in (args.only_packages or "").split(",") if s.strip()]
    if only_pkgs:
        # One cargo invocation for the whole batch: feature unification then applies across the
        # listed packages (the synthetic activity shim keeps eframe/winit's Android backend on).
        for extra_pkg in extra.get("extra_stage_packages", []):
            if extra_pkg not in only_pkgs:
                only_pkgs.append(extra_pkg)
        t0 = time.time()
        cmd = ["cargo", "ndk", "-t", "arm64-v8a", "build", *profile_args]
        for pkg in only_pkgs:
            cmd += ["-p", pkg]
        log(f"stage build: {' '.join(cmd)}")
        r = run(cmd, cwd=clone, env=env, log_path=cargo_log)
        errs = [ln for ln in r.stdout.splitlines() if re.match(r"^error(\[|:)", ln)]
        meta["cargoSeconds"] = int(time.time() - t0)
        meta["onlyPackages"] = only_pkgs
        if r.returncode != 0:
            log(f"stage failed rc={r.returncode}; first errors:")
            print(chr(10).join(errs[:40]))
            print(chr(10).join(r.stdout.splitlines()[-40:]))
            meta["stageFailed"] = "stage"
            meta["errors"] = errs[:40]
            write_meta(out_dir, app_short, meta)
            raise SystemExit(r.returncode)
        log(f"stage ok ({len(only_pkgs)} packages, {meta['cargoSeconds']}s)")
        meta["stageFailed"] = None
        write_meta(out_dir, app_short, meta)
        raise SystemExit(0)
    if args.check_only:
        check_env = env.copy()
        for k in ("CARGO_PROFILE_RELEASE_DEBUG", "CARGO_PROFILE_RELEASE_LTO"):
            check_env.pop(k, None)
        check_cmd = ["cargo", "ndk", "-t", "arm64-v8a", "check", "-p", pkg_name]
        t0 = time.time()
        r = run(check_cmd, cwd=clone, env=check_env, log_path=cargo_log)
        errs = [ln for ln in r.stdout.splitlines() if re.match(r"^error(\[|:)", ln)]
        meta["checkOnly"] = True
        meta["cargoSeconds"] = int(time.time() - t0)
        meta["stageFailed"] = None if r.returncode == 0 else "check"
        meta["errors"] = errs[:60]
        write_meta(out_dir, app_short, meta)
        log(f"cargo check rc={r.returncode}; {len(errs)} error lines")
        print(chr(10).join(errs[:60]))
        raise SystemExit(0 if r.returncode == 0 else 2)
    cargo_cmd = ["cargo", "ndk", "-t", "arm64-v8a", "-o", f"apps/{pkg_dir}/jniLibs", "build",
                 *profile_args, "-p", pkg_name]
    t0 = time.time()
    r = run(cargo_cmd, cwd=clone, env=env, log_path=cargo_log)
    meta["cargoSeconds"] = int(time.time() - t0)
    if r.returncode != 0:
        errs = [ln for ln in r.stdout.splitlines() if re.match(r"^error(\[|:)", ln)]
        log("cargo failed; first errors:")
        print("\n".join(errs[:30]))
        print("\n".join(r.stdout.splitlines()[-60:]))
        meta["stageFailed"] = "cargo"
        meta["errors"] = errs[:30]
        write_meta(out_dir, app_short, meta)
        raise SystemExit(2)
    so_path = os.path.join(clone, "apps", pkg_dir, "jniLibs", "arm64-v8a", "libmain.so")
    if not os.path.isfile(so_path):
        meta["stageFailed"] = "cargo-no-so"
        write_meta(out_dir, app_short, meta)
        raise SystemExit("cargo succeeded but libmain.so is missing")
    meta["soBytes"] = os.path.getsize(so_path)
    log(f"libmain.so: {meta['soBytes']} bytes, cargo took {meta['cargoSeconds']}s")

    gradle_log = os.path.join(out_dir, f"{app_short}-gradle.log")
    android_dir = os.path.join(dest, "android")
    app_gradle = os.path.join(android_dir, "app", "build.gradle")
    gtext = open(app_gradle, encoding="utf-8").read()
    gtext = re.sub(r'versionName\s*=\s*"[^"]*"', f'versionName = "{version}"', gtext)
    gtext = re.sub(r'versionCode\s*=\s*\d+', f'versionCode = {format_version_code(version)}', gtext)
    open(app_gradle, "w", encoding="utf-8", newline="\n").write(gtext)
    system_gradle = shutil.which("gradle")
    if system_gradle:
        gradle_cmd = [system_gradle, "assembleRelease", "--no-daemon", "--console=plain", "-Dhttp.nonProxyHosts=*"]
    else:
        gradle_cmd = [os.path.join(android_dir, "gradlew"), "assembleRelease", "--no-daemon", "--console=plain"]
    t0 = time.time()
    r = run(gradle_cmd, cwd=android_dir, env=env, log_path=gradle_log)
    meta["gradleSeconds"] = int(time.time() - t0)
    if r.returncode != 0:
        log("gradle failed; last lines:")
        print("\n".join(r.stdout.splitlines()[-60:]))
        meta["stageFailed"] = "gradle"
        meta["errors"] = [ln for ln in r.stdout.splitlines() if "error:" in ln.lower() or "FAILURE" in ln][:30]
        write_meta(out_dir, app_short, meta)
        raise SystemExit(3)
    apk_candidates = glob.glob(os.path.join(android_dir, "app", "build", "outputs", "apk", "**", "*.apk"), recursive=True)
    apk_candidates = [p for p in apk_candidates if not p.endswith("-unsigned.apk")] or apk_candidates
    if not apk_candidates:
        meta["stageFailed"] = "gradle-no-apk"
        write_meta(out_dir, app_short, meta)
        raise SystemExit("gradle succeeded but no APK was found")
    apk = sorted(apk_candidates, key=lambda p: ("release" not in p, p))[0]
    log(f"APK: {apk} ({os.path.getsize(apk)} bytes)")

    verification = verify_apk(apk, so_path, version, meta, out_dir, app_short)
    meta["verification"] = verification

    asset_name = f"{args.app}-{version}-android-arm64.apk"
    out_apk = os.path.join(out_dir, asset_name)
    shutil.copyfile(apk, out_apk)
    sha = sha256_file(out_apk)
    meta.update({"assetName": asset_name, "apkBytes": os.path.getsize(out_apk), "sha256": sha, "stageFailed": None})

    published = None
    if not args.no_publish:
        pc = subprocess.run([sys.executable, os.path.join(ROOT, "scripts", "publish-suite-asset.py"),
                             "publish", "--apk", out_apk, "--asset-name", asset_name,
                             "--version", version, "--repo", release_repo, "--release-tag", release_tag],
                            capture_output=True, text=True)
        print(pc.stdout[-3000:])
        if pc.returncode != 0:
            meta["stageFailed"] = "publish"
            meta["publishError"] = (pc.stderr or pc.stdout)[-1500:]
            write_meta(out_dir, app_short, meta)
            raise SystemExit(f"publish failed: {pc.stderr[-800:]}")
        try:
            published = json.loads(pc.stdout[pc.stdout.index("{"):pc.stdout.rindex("}") + 1])
        except Exception:
            published = {"raw": pc.stdout[-1000:]}
        meta["published"] = published
    meta_path = write_meta(out_dir, app_short, meta)

    gh_out = os.environ.get("GITHUB_OUTPUT")
    if gh_out:
        with open(gh_out, "a", encoding="utf-8") as f:
            f.write(f"version={version}\n")
            f.write(f"asset_name={asset_name}\n")
            f.write(f"size_bytes={os.path.getsize(out_apk)}\n")
            f.write(f"sha256={sha}\n")
            f.write(f"upstream_tag={upstream_tag}\n")
            f.write(f"upstream_sha={upstream_sha}\n")
            f.write(f"package_id={verification.get('package', '')}\n")
            f.write(f"metadata={meta_path}\n")
            if published:
                f.write(f"asset_url={published.get('assetUrl', '')}\n")
    gh_sum = os.environ.get("GITHUB_STEP_SUMMARY")
    if gh_sum:
        with open(gh_sum, "a", encoding="utf-8") as f:
            f.write(f"\n### {args.app} {version} - {asset_name}\n")
            f.write(f"- upstream `{cfg['repo']}` `{upstream_tag}` ({upstream_sha})\n")
            f.write(f"- package `{verification.get('package')}` versionName `{verification.get('versionName')}`\n")
            f.write(f"- APK {os.path.getsize(out_apk)} bytes, sha256 `{sha}`\n")
            f.write(f"- 16KB zipalign: `{verification.get('zipalign_16k')}`; libmain AArch64: `{verification.get('readelf_aarch64')}`; `/Users/` strings: `{verification.get('users_path_strings')}`\n")
            if published:
                f.write(f"- asset: {published.get('assetUrl')}\n")
            if WARNINGS:
                f.write("- warnings:\n" + "".join(f"  - {w}\n" for w in WARNINGS))
    log(f"DONE {args.app} {version}: {asset_name} ({os.path.getsize(out_apk)} bytes) sha256={sha}")


def verify_apk(apk, so_path, expected_version, meta, out_dir, app_short):
    res = {}
    sdk = os.environ.get("ANDROID_HOME", os.path.expanduser("~/Android/Sdk"))
    bt = None
    for cand in sorted(glob.glob(os.path.join(sdk, "build-tools", "*")), reverse=True):
        if os.path.isfile(os.path.join(cand, "aapt2")):
            bt = cand
            break
    if bt is None:
        warn("aapt2 not found; skipping badging")
        return res
    aapt2 = os.path.join(bt, "aapt2")
    badging = run([aapt2, "dump", "badging", apk]).stdout
    open(os.path.join(out_dir, f"{app_short}-badging.txt"), "w", encoding="utf-8").write(badging)
    m = re.search(r"package: name='([^']+)' versionCode='([^']*)' versionName='([^']*)'", badging)
    if m:
        res["package"], res["versionCode"], res["versionName"] = m.group(1), m.group(2), m.group(3)
    nc = re.search(r"native-code: '([^']*)'", badging)
    res["nativeCode"] = nc.group(1) if nc else ""
    res["has_libmain"] = "lib/arm64-v8a/libmain.so" in run(["unzip", "-l", apk]).stdout
    log(f"badging: package={res.get('package')} versionName={res.get('versionName')} native-code={res['nativeCode']} libmain={res['has_libmain']}")

    za = os.path.join(bt, "zipalign")
    if os.path.isfile(za):
        r = run([za, "-c", "-P", "16", "4", apk])
        res["zipalign_16k"] = (r.returncode == 0)
        if r.returncode != 0:
            r2 = run([za, "-c", "4", apk])
            res["zipalign_4k"] = (r2.returncode == 0)
            warn(f"zipalign -P 16 failed (4k align: {res['zipalign_4k']}): {r.stdout.strip()[-200:]}")
    else:
        warn("zipalign not found")

    ndk = os.environ.get("ANDROID_NDK_HOME") or os.environ.get("ANDROID_NDK_ROOT") or os.path.expanduser("~/android-sdk/ndk/28.2.13676358")
    readelf = None
    for cand in glob.glob(os.path.join(ndk, "toolchains", "llvm", "prebuilt", "*", "bin", "llvm-readelf")):
        if os.path.isfile(cand):
            readelf = cand
            break
    if readelf and os.path.isfile(so_path):
        hdr = run([readelf, "-h", so_path]).stdout
        res["readelf_aarch64"] = "AArch64" in hdr
        res["readelf_machine"] = next((ln.strip() for ln in hdr.splitlines() if "Machine:" in ln), "")
    else:
        warn("llvm-readelf or libmain.so not found for ELF header check")

    if os.path.isfile(so_path):
        strings_out = run(["strings", "-a", so_path]).stdout
        res["users_path_strings"] = sum(1 for ln in strings_out.splitlines() if "/Users/" in ln)
        res["home_path_strings"] = sum(1 for ln in strings_out.splitlines() if "/home/runner" in ln)
        res["source_tree_strings"] = sum(1 for ln in strings_out.splitlines() if "/src/apps/" in ln)
        log(f"strings: /Users/={res['users_path_strings']} /home/runner={res['home_path_strings']} /src/apps/={res['source_tree_strings']}")
        if res["users_path_strings"]:
            warn(f"libmain.so still contains {res['users_path_strings']} '/Users/' path strings")

    problems = []
    if res.get("versionName") and res["versionName"] != expected_version:
        problems.append(f"versionName {res['versionName']} != {expected_version}")
    if "arm64-v8a" not in res.get("nativeCode", ""):
        problems.append(f"native-code missing arm64-v8a ({res.get('nativeCode')})")
    if not res.get("has_libmain"):
        problems.append("APK does not contain lib/arm64-v8a/libmain.so")
    if res.get("readelf_aarch64") is False:
        problems.append("libmain.so is not AArch64")
    if problems:
        meta["stageFailed"] = "verify"
        meta["errors"] = problems
        write_meta(out_dir, app_short, meta)
        raise SystemExit("APK verification failed: " + "; ".join(problems))
    return res


if __name__ == "__main__":
    main()
