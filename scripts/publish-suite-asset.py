#!/usr/bin/env python3
"""Publish an ArtCraft Android suite APK and refresh the suite release's SHA256SUMS.txt.

The shared suite release (default v2026.12.22 on tzhazuma/artcraft-android) is the single feed the
Craft Launcher reads. This script only ever uploads *our* exact asset filename with --clobber and
regenerates SHA256SUMS.txt from the GitHub API's asset `digest` fields (never downloading APKs).
It never deletes or recreates the release.

Usage:
  publish-suite-asset.py publish --apk <file> --asset-name <catalog>-<ver>-android-arm64.apk \
      [--repo tzhazuma/artcraft-android] [--release-tag v2026.12.22]
  publish-suite-asset.py sums [--repo ...] [--release-tag ...] [--verify-asset <name>]
"""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time


def log(msg):
    print(f"[publish-suite-asset] {msg}", flush=True)


def run(cmd, retries=1, delay=3):
    last = None
    for i in range(retries):
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode == 0:
            return r
        last = r
        if i + 1 < retries:
            time.sleep(delay + i * delay)
    return last


def gh_api_json(path, retries=6):
    last = None
    for i in range(retries):
        r = subprocess.run(["gh", "api", path], capture_output=True, text=True)
        if r.returncode == 0:
            try:
                return json.loads(r.stdout)
            except Exception as e:  # truncated response
                last = f"invalid json: {e}"
        else:
            last = (r.stderr or r.stdout).strip()[:300]
        time.sleep(2 + i * 2)
    raise RuntimeError(f"gh api {path} failed after {retries} tries: {last}")


def fetch_release(repo, tag):
    return gh_api_json(f"repos/{repo}/releases/tags/{tag}")


def build_sums(release):
    lines = []
    for a in release.get("assets", []):
        name = a.get("name", "")
        if name == "SHA256SUMS.txt" or not name:
            continue
        digest = a.get("digest") or ""
        if digest.startswith("sha256:"):
            digest = digest[len("sha256:"):]
        if not digest:
            continue
        lines.append(f"{digest}  {name}")
    lines.sort(key=lambda line: line.split("  ", 1)[1])
    return "\n".join(lines) + ("\n" if lines else "")


def refresh_sums(repo, tag, verify_asset=None, expected_sha=None, attempts=6):
    """Regenerate SHA256SUMS.txt from live release asset digests and upload it (--clobber)."""
    for attempt in range(attempts):
        rel = fetch_release(repo, tag)
        assets = {a["name"]: a for a in rel.get("assets", [])}
        if verify_asset:
            asset = assets.get(verify_asset)
            digest = (asset or {}).get("digest") or ""
            if asset is None or not digest:
                log(f"asset {verify_asset} not visible with a digest yet (try {attempt + 1})")
                time.sleep(4 + attempt * 2)
                continue
            if expected_sha and digest != "sha256:" + expected_sha:
                log(f"digest not yet updated for {verify_asset} (try {attempt + 1})")
                time.sleep(4 + attempt * 2)
                continue
        content = build_sums(rel)
        with tempfile.TemporaryDirectory() as td:
            path = os.path.join(td, "SHA256SUMS.txt")
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                f.write(content)
            r = run(["gh", "release", "upload", tag, path, "--clobber", "-R", repo], retries=3, delay=3)
            if r.returncode != 0:
                log(f"SHA256SUMS.txt upload failed (try {attempt + 1}): {(r.stderr or r.stdout).strip()[:300]}")
                time.sleep(4 + attempt * 2)
                continue
        time.sleep(2)
        rel2 = fetch_release(repo, tag)
        names = {a["name"] for a in rel2.get("assets", [])}
        if "SHA256SUMS.txt" in names:
            # if another job clobbered it a moment later, re-building on next attempt converges
            return content
    raise RuntimeError("could not refresh SHA256SUMS.txt after retries")


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def cmd_publish(args):
    apk = os.path.abspath(args.apk)
    if not os.path.isfile(apk):
        raise SystemExit(f"APK not found: {apk}")
    name = args.asset_name
    if not name.endswith(".apk") or "/" in name or "\\" in name:
        raise SystemExit(f"bad asset name: {name}")
    sha = sha256_file(apk)
    size = os.path.getsize(apk)
    with tempfile.TemporaryDirectory() as td:
        staged = os.path.join(td, name)
        shutil.copyfile(apk, staged)
        log(f"uploading {name} ({size} bytes, sha256 {sha}) to {args.repo}@{args.release_tag}")
        r = run(["gh", "release", "upload", args.release_tag, staged, "--clobber", "-R", args.repo],
                retries=5, delay=4)
        if r.returncode != 0:
            raise SystemExit(f"upload failed: {(r.stderr or r.stdout).strip()[:800]}")
    refresh_sums(args.repo, args.release_tag, verify_asset=name, expected_sha=sha)
    rel = fetch_release(args.repo, args.release_tag)
    asset = next((a for a in rel.get("assets", []) if a["name"] == name), None)
    if asset is None:
        raise SystemExit(f"asset {name} not found on release after upload")
    digest = (asset.get("digest") or "").replace("sha256:", "")
    if digest and digest != sha:
        raise SystemExit(f"digest mismatch after upload: api={digest} local={sha}")
    summary = {
        "assetName": name,
        "version": args.version,
        "sizeBytes": asset.get("size", size),
        "sha256": digest or sha,
        "localSha256": sha,
        "assetUrl": asset.get("browser_download_url"),
        "releaseUrl": rel.get("html_url"),
        "releaseTag": args.release_tag,
        "repo": args.repo,
        "inSuiteFeed": True,
    }
    print(json.dumps(summary, indent=2))
    return 0


def cmd_sums(args):
    content = refresh_sums(args.repo, args.release_tag, verify_asset=args.verify_asset, attempts=6)
    log(f"SHA256SUMS.txt refreshed ({len(content.splitlines())} entries)")
    print(content)
    return 0


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="command", required=True)
    common = dict(default="tzhazuma/artcraft-android")

    pp = sub.add_parser("publish")
    pp.add_argument("--apk", required=True)
    pp.add_argument("--asset-name", required=True)
    pp.add_argument("--version", default="")
    pp.add_argument("--repo", default=common["default"])
    pp.add_argument("--release-tag", default="v2026.12.22")
    pp.set_defaults(func=cmd_publish)

    ps = sub.add_parser("sums")
    ps.add_argument("--repo", default=common["default"])
    ps.add_argument("--release-tag", default="v2026.12.22")
    ps.add_argument("--verify-asset", default=None)
    ps.set_defaults(func=cmd_sums)

    args = p.parse_args()
    sys.exit(args.func(args))


if __name__ == "__main__":
    main()
