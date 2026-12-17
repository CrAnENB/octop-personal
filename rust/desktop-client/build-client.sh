#!/usr/bin/env bash
# Assemble the Octop Windows desktop client directory from the Electron runtime,
# the Rust sidecar and the built dashboard.
#
# Usage: build-client.sh [output-dir]
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
OUT="${1:-$ROOT/dist/client/Octop-win-x64}"

ELECTRON_DIST="$HERE/node_modules/electron/dist"
API_EXE="${OCTOP_API_EXE:-$ROOT/rust/target/release/octop-api.exe}"
# The personal edition ships its own admin-free dashboard; set
# OCTOP_DASHBOARD_DIR to override (e.g. the upstream Python dashboard build).
DASHBOARD_DIR="${OCTOP_DASHBOARD_DIR:-$HERE/personal-ui}"
ICON="$ROOT/desktop/src/resources/icon.ico"
VERSION="${OCTOP_VERSION:-1.20.0}"

for required in "$ELECTRON_DIST/electron.exe" "$API_EXE" "$DASHBOARD_DIR/index.html" "$ICON"; do
  if [ ! -e "$required" ]; then
    echo "build-client: missing required input: $required" >&2
    exit 1
  fi
done

rm -rf "$OUT"
mkdir -p "$OUT/resources/app/src" "$OUT/resources/bin"

cp -R "$ELECTRON_DIST/." "$OUT/"
mv "$OUT/electron.exe" "$OUT/Octop.exe"
rm -f "$OUT/resources/default_app.asar"

cp "$HERE/src/main.js" "$OUT/resources/app/src/main.js"
cp "$HERE/src/preload.js" "$OUT/resources/app/src/preload.js"
cp "$HERE/src/updater.js" "$OUT/resources/app/src/updater.js"
cat > "$OUT/resources/app/package.json" <<EOF
{
  "name": "octop-desktop",
  "productName": "Octop",
  "version": "$VERSION",
  "private": true,
  "description": "Octop desktop client (Rust sidecar)",
  "main": "src/main.js"
}
EOF

cp "$API_EXE" "$OUT/resources/bin/octop-api.exe"
cp -R "$DASHBOARD_DIR" "$OUT/resources/dashboard"
# Never ship historical .bak/*.bak-* backups that live beside the dashboard sources.
find "$OUT/resources/dashboard" -type f -name '*.bak*' -delete
cp "$ICON" "$OUT/resources/icon.ico"
# Local offline voice transcription helper (voice-input plugin).
mkdir -p "$OUT/resources/voice"
cp "$HERE/resources/voice/transcribe.py" "$OUT/resources/voice/transcribe.py"

# Keep only the locales the shell ships with (matches upstream electronLanguages).
if [ -d "$OUT/locales" ]; then
  find "$OUT/locales" -type f ! -name 'en-US.pak' ! -name 'zh-CN.pak' -delete
fi

printf '%s\n' "$VERSION" > "$OUT/resources/client-version.txt"

# Launcher that strips Electron/Node host env vars before starting the shell.
# Shortcuts point here so a poisoned parent environment cannot break startup.
cat > "$OUT/start-octop.cmd" <<'BAT'
@echo off
setlocal
set "APP_DIR=%~dp0"
set "ELECTRON_RUN_AS_NODE="
set "NODE_OPTIONS="
set "ELECTRON_NO_ATTACH_CONSOLE="
start "" "%APP_DIR%Octop.exe" %*
endlocal
BAT
unix2dos "$OUT/start-octop.cmd" 2>/dev/null || true

echo "built desktop client: $OUT"
du -sh "$OUT"
