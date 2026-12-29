#!/bin/bash
# Give GameActivity's `android_main` thread a 16 MB stack instead of bionic's default 1 MB.
#
# Why this exists: SolidCraft 0.70 initializes ~331 KB structs (Session / SolveApp) by value on
# the stack. The eframe app-creator closure's frame is ~995 KB and SolveApp::new's own frame is
# ~692 KB, so android_main overflowed the 1 MB thread stack and crashed with
#   SIGSEGV, code 2 (SEGV_ACCERR), "stack pointer is not in a rw map; likely due to stack overflow"
# before the first frame was drawn. Desktop main threads have 8 MB, so this never showed there.
#
# The thread is created by android_native_app_glue.c inside the `android-activity` crate, which is
# a dependency (0.6.1) compiled from crates.io. This script points `[patch.crates-io]
# android-activity` at `upstream/android-activity-bigstack`, a vendored copy of 0.6.1 whose only
# change is `pthread_attr_setstacksize(&attr, 16 * 1024 * 1024)` before `pthread_create`.
#
# Idempotent. Run once after the upstream sync and before build-so.sh:
#   patches/solidcraft-android/upstream/setup-android-activity-bigstack.sh [clone-dir]
set -euo pipefail

CLONE="${1:-$HOME/artcraft-android/src/solidcraft}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# The patch path is relative to the workspace root (the clone's Cargo.toml).
REL="../../patches/$(basename "$(dirname "$HERE")")/upstream/android-activity-bigstack"

[ -f "$CLONE/Cargo.toml" ] || { echo "FAIL: no Cargo.toml at $CLONE" >&2; exit 2; }
[ -f "$HERE/android-activity-bigstack/Cargo.toml" ] || { echo "FAIL: vendored android-activity missing at $HERE/android-activity-bigstack" >&2; exit 2; }

/usr/bin/python3 - "$CLONE/Cargo.toml" "$REL" <<'PY'
import pathlib, sys
cargo, rel = pathlib.Path(sys.argv[1]), sys.argv[2]
text = cargo.read_text()
needle = "[patch.crates-io]"
line = f'android-activity = {{ path = "{rel}" }}'
if line in text:
    print("android-activity big-stack patch already present")
    raise SystemExit(0)
if needle not in text:
    print("FAIL: no [patch.crates-io] table in the workspace root", file=sys.stderr)
    raise SystemExit(2)
cargo.write_text(text.replace(needle, needle + "\n" + line, 1))
print("added android-activity big-stack patch:", line)
PY
