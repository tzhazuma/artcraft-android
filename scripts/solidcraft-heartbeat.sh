#!/usr/bin/env bash
# Live external heartbeat for the SolidCraft v0.70.0 builds.
#
# GitHub-hosted runners occasionally deliver a shutdown signal mid-step (exit 143); on that path
# `if: always()` post steps (cache save, artifact upload) are skipped, so a killed job leaves no
# progress information behind. This script is started detached (`setsid ... &`) from a build job
# and patches one comment on the `solidcraft-heartbeat v0.70.0` issue every INTERVAL seconds with
# the current batch label, memory + swap, disk, top RSS processes (with command line), rlib count
# and target dir size. Read it live:
#   gh api repos/tzhazuma/artcraft-android/issues/<n>/comments
set -uo pipefail

LABEL_FILE="${HB_LABEL_FILE:-/tmp/solidcraft-hb-label}"
INTERVAL="${HB_INTERVAL:-60}"
REPO="${GITHUB_REPOSITORY:-tzhazuma/artcraft-android}"
TARGET="${CARGO_TARGET_DIR:-/home/runner/solidcraft-target}"
ISSUE_TITLE="solidcraft-heartbeat v0.70.0"

issue=""
for i in 1 2 3 4 5 6; do
  issue=$(gh api "search/issues?q=repo:${REPO}+is:issue+is:open+in:title+solidcraft-heartbeat" --jq '.items[0].number' 2>/dev/null | tr -d '[:space:]')
  if [ -n "$issue" ] && [ "$issue" != "null" ]; then break; fi
  gh api -X POST "repos/${REPO}/issues" \
    -f title="${ISSUE_TITLE}" \
    -f body="Live progress heartbeat for the SolidCraft v0.70.0 release builds. Each comment is patched every ${INTERVAL}s by the running job (label, memory/swap, disk, top RSS with command line, rlib count, target size). A job killed by a runner shutdown still reports its last state here." >/dev/null 2>&1 || true
  sleep 3
done
if [ -z "$issue" ] || [ "$issue" = "null" ]; then echo "heartbeat: could not find/create issue"; exit 0; fi

cid=$(gh api -X POST "repos/${REPO}/issues/${issue}/comments" -f body="heartbeat starting on $(hostname)" --jq '.id' 2>/dev/null | tr -d '[:space:]')
if [ -z "$cid" ] || [ "$cid" = "null" ]; then echo "heartbeat: could not create comment on issue $issue"; exit 0; fi
echo "heartbeat: issue=$issue comment=$cid url=https://github.com/${REPO}/issues/${issue}#issuecomment-${cid}"

while true; do
  label=$(cat "$LABEL_FILE" 2>/dev/null || echo "starting")
  snap=$(
    echo "run ${GITHUB_RUN_ID:-?} attempt ${GITHUB_RUN_ATTEMPT:-?} host $(hostname) time $(date -u +%H:%M:%SZ)"
    free -m 2>/dev/null | head -3
    echo "swap: $(swapon --show 2>/dev/null | tail -n +2 | tr '\n' ';')"
    df -h /home/runner 2>/dev/null | tail -1
    echo "top RSS (kB, cmd):"
    ps -eo rss,args --sort=-rss 2>/dev/null | head -4 | cut -c1-190
    echo "rlibs: $(find "$TARGET" -name '*.rlib' 2>/dev/null | wc -l) deps-files: $(ls "$TARGET/aarch64-linux-android/release/deps" 2>/dev/null | wc -l) target: $(du -sh "$TARGET" 2>/dev/null | cut -f1) sccache: $(du -sh /home/runner/.sccache 2>/dev/null | cut -f1)"
    echo "rustc running: $(ps -eo comm 2>/dev/null | grep -c '^rustc$')"
  )
  body=$(printf '**solidcraft v0.70.0** label: `%s`\n```\n%s\n```\n' "${label}" "${snap}")
  gh api -X PATCH "repos/${REPO}/issues/comments/${cid}" -f body="${body}" >/dev/null 2>&1 || true
  sleep "$INTERVAL"
done
