#!/usr/bin/env bash
set -euo pipefail

USER_UID="$(id -u)"
PLIST_PATH="$HOME/Library/LaunchAgents/com.macfiles.app.plist"
APP_DST="/Applications/MacFiles.app"

echo "==> Stopping MacFiles..."
launchctl bootout "gui/$USER_UID/com.macfiles.app" 2>/dev/null || true
pkill -f "MacFiles.app/Contents/MacOS/macfiles" 2>/dev/null || true
rm -f "$PLIST_PATH"
rm -rf "$APP_DST"

echo "==> MacFiles removed from /Applications. Config & transfer ledger remain safely in ~/Library/Application Support/MacFiles/."
