#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_SRC="$ROOT_DIR/target/bundle/MacFiles.app"
APP_DST="/Applications/MacFiles.app"
LAUNCH_AGENTS_DIR="$HOME/Library/LaunchAgents"
PLIST_PATH="$LAUNCH_AGENTS_DIR/com.macfiles.app.plist"
USER_UID="$(id -u)"

if [[ "${1:-}" != "--skip-build" ]]; then
  "$ROOT_DIR/scripts/bundle_app.sh"
fi

echo "==> Stopping any running MacFiles instance..."
launchctl bootout "gui/$USER_UID/com.macfiles.app" 2>/dev/null || true
pkill -f "MacFiles.app/Contents/MacOS/macfiles" 2>/dev/null || true
sleep 0.4

echo "==> Installing to $APP_DST..."
rm -rf "$APP_DST"
cp -R "$APP_SRC" "$APP_DST"
if ! codesign --verify --deep --strict "$APP_DST" >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP_DST" >/dev/null 2>&1 || true
fi
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -u "$APP_SRC" >/dev/null 2>&1 || true
rm -rf "$APP_SRC"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$APP_DST" >/dev/null 2>&1 || true

echo "==> Registering Launch at Login..."
launchctl bootout "gui/$USER_UID/com.macfiles.app" 2>/dev/null || true
rm -f "$PLIST_PATH"
"$APP_DST/Contents/MacOS/macfiles" --enable-autostart || true

open "$APP_DST"

sleep 1
echo "==> MacFiles installed to $APP_DST and enabled at Login!"
