#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_SRC="$ROOT_DIR/target/bundle/MacFiles.app"
STAGE_DIR="$ROOT_DIR/target/dmg-stage"
DMG_OUT="$ROOT_DIR/MacFiles.dmg"

if [[ "${1:-}" != "--skip-bundle" ]]; then
  "$ROOT_DIR/scripts/bundle_app.sh"
fi

rm -rf "$STAGE_DIR" "$DMG_OUT"
mkdir -p "$STAGE_DIR"
cp -R "$APP_SRC" "$STAGE_DIR/MacFiles.app"
ln -s /Applications "$STAGE_DIR/Applications"

hdiutil create -volname "MacFiles" -srcfolder "$STAGE_DIR" -ov -format UDZO "$DMG_OUT" >/dev/null
rm -rf "$STAGE_DIR"

SIGN_IDENTITY="${APPLE_SIGN_IDENTITY:-}"
if [[ -z "$SIGN_IDENTITY" ]]; then
  SIGN_IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -n 1 || true)"
fi
if [[ -n "$SIGN_IDENTITY" ]]; then
  echo "==> Signing disk image with ${SIGN_IDENTITY}..."
  codesign --force --timestamp --sign "$SIGN_IDENTITY" "$DMG_OUT"
fi

echo "==> Created installer disk image: $DMG_OUT"
