#!/usr/bin/env python3
import glob, hashlib, json, os, pathlib, subprocess, sys, tempfile

tag = sys.argv[1] if len(sys.argv) > 1 else "v2026.12.25-candidates"
expected_fp = "9c0dbe75bdd9397ed171b8562105d9d51e814753ef9b488634cf0fb60524f066"

b64 = os.environ["MAC_DEBUG_KEYSTORE_B64"]
with tempfile.TemporaryDirectory() as td:
    ks = os.path.join(td, "debug.keystore")
    with open(ks, "wb") as f:
        import base64
        f.write(base64.b64decode(b64))
    os.chmod(ks, 0o600)

    work = os.path.join(td, "dl")
    os.makedirs(work)
    subprocess.run(["gh", "release", "download", tag, "--repo", os.environ.get("SUITE_RELEASE_REPO", "tzhazuma/artcraft-android"), "--dir", work], check=True)
    apks = sorted(glob.glob(os.path.join(work, "*.apk")))
    if not apks:
        raise SystemExit("no APKs downloaded from release " + tag)

    bt = None
    sdk = os.environ.get("ANDROID_HOME", "")
    for cand in sorted(glob.glob(os.path.join(sdk, "build-tools", "*")), reverse=True):
        if os.path.isfile(os.path.join(cand, "apksigner")):
            bt = cand
            break
    if not bt:
        raise SystemExit("apksigner not found")

    outdir = os.path.join(td, "signed")
    os.makedirs(outdir)
    rows = []
    for apk in apks:
        name = os.path.basename(apk)
        out_apk = os.path.join(outdir, name)
        subprocess.run([
            os.path.join(bt, "apksigner"), "sign",
            "--ks", ks, "--ks-pass", "pass:android", "--key-pass", "pass:android",
            "--ks-key-alias", "androiddebugkey",
            "--out", out_apk, apk,
        ], check=True)
        ver = subprocess.run([os.path.join(bt, "apksigner"), "verify", "--print-certs", out_apk], capture_output=True, text=True, check=True).stdout
        norm = ver.lower().replace(":", "").replace(" ", "")
        if expected_fp not in norm:
            raise SystemExit(f"cert fingerprint mismatch on {name}: {ver}")
        sha = hashlib.sha256(open(out_apk, "rb").read()).hexdigest()
        rows.append((sha, name, os.path.getsize(out_apk)))
        subprocess.run(["gh", "release", "upload", tag, out_apk, "--clobber", "--repo", os.environ.get("SUITE_RELEASE_REPO", "tzhazuma/artcraft-android")], check=True)
        print(f"RESIGNED_VERIFIED {name} {rows[-1][2]} {sha}", flush=True)

    sums_path = os.path.join(outdir, "SHA256SUMS.txt")
    with open(sums_path, "w") as f:
        for sha, name, _ in rows:
            f.write(f"{sha}  {name}\n")
    subprocess.run(["gh", "release", "upload", tag, sums_path, "--clobber", "--repo", os.environ.get("SUITE_RELEASE_REPO", "tzhazuma/artcraft-android")], check=True)
    print(f"ALL_RESIGNED_COUNT={len(rows)}")
