#!/usr/bin/env bash
# AIWAH: send a macOS build to our update server. The app carries API keys and this repository is
# public, so builds go only there, never to GitHub releases or unencrypted artifacts.
# Needs: BUNDLE (bundle directory), UPDATE_SSH_KEY, UPDATE_KNOWN_HOSTS, UPDATE_SSH_DEST (user@host).
set -euo pipefail

BASE_URL="https://minutes-updates.aiwahconnect.com"
VERSION=$(python3 -c "import json;print(json.load(open('frontend/src-tauri/tauri.conf.json'))['version'])")
TARBALL=$(ls "$BUNDLE"/macos/*.app.tar.gz | head -1)
DMG=$(ls "$BUNDLE"/dmg/*.dmg | head -1)
[ -s "$TARBALL.sig" ] || { echo "No update signature: is TAURI_SIGNING_PRIVATE_KEY set?"; exit 1; }

OUT=$(mktemp -d)
NAME="AiwahMinutes_${VERSION}_aarch64.app.tar.gz"
cp "$TARBALL" "$OUT/$NAME"
cp "$DMG" "$OUT/AiwahMinutes_latest_aarch64.dmg"
VERSION="$VERSION" SIG="$(cat "$TARBALL.sig")" URL="$BASE_URL/$NAME" python3 - > "$OUT/latest.json" <<'PY'
import datetime, json, os
print(json.dumps({
    "version": os.environ["VERSION"],
    "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "platforms": {"darwin-aarch64": {"signature": os.environ["SIG"], "url": os.environ["URL"]}},
}, indent=2))
PY
# Readable by the web server (the macOS rsync has no --chmod).
chmod 644 "$OUT"/*

KEY=$(mktemp); HOSTS=$(mktemp)
trap 'rm -f "$KEY" "$HOSTS"' EXIT
printf '%s\n' "$UPDATE_SSH_KEY" > "$KEY"; chmod 600 "$KEY"
printf '%s\n' "$UPDATE_KNOWN_HOSTS" > "$HOSTS"
RSH="ssh -i $KEY -o IdentitiesOnly=yes -o UserKnownHostsFile=$HOSTS -o StrictHostKeyChecking=yes"

# The files first, latest.json last, so the server never points at a half-uploaded build.
rsync -tp -e "$RSH" "$OUT/$NAME" "$OUT/AiwahMinutes_latest_aarch64.dmg" "$UPDATE_SSH_DEST:./"
rsync -tp -e "$RSH" "$OUT/latest.json" "$UPDATE_SSH_DEST:./"
echo "Published $VERSION"
