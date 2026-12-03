#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_SRC="$ROOT_DIR/target/bundle/MacFiles.app"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -n 1)"
ARCH="$(uname -m)"
PKG_ROOT="$ROOT_DIR/target/pkg-root"
PKG_SCRIPTS="$ROOT_DIR/target/pkg-scripts"
PKG_OUT="$ROOT_DIR/MacFiles-v${VERSION}-${ARCH}.pkg"

if [[ "${1:-}" != "--skip-bundle" ]]; then
  "$ROOT_DIR/scripts/bundle_app.sh"
fi

rm -rf "$PKG_ROOT" "$PKG_SCRIPTS" "$PKG_OUT"
mkdir -p "$PKG_ROOT/Applications" "$PKG_SCRIPTS"
COPYFILE_DISABLE=1 cp -R "$APP_SRC" "$PKG_ROOT/Applications/MacFiles.app"
xattr -cr "$PKG_ROOT/Applications/MacFiles.app" 2>/dev/null || true

# Post-install script: stop any older instance and launch MacFiles cleanly for the logged-in console user
cat > "$PKG_SCRIPTS/postinstall" << 'EOF'
#!/usr/bin/env bash
set -e
CONSOLE_USER="$(stat -f "%Su" /dev/console || true)"
if [[ -n "$CONSOLE_USER" && "$CONSOLE_USER" != "root" ]]; then
  USER_UID="$(id -u "$CONSOLE_USER")"
  sudo -u "$CONSOLE_USER" pkill -f "MacFiles.app/Contents/MacOS/macfiles" 2>/dev/null || true
  sleep 0.3
  launchctl asuser "$USER_UID" sudo -u "$CONSOLE_USER" open /Applications/MacFiles.app >/dev/null 2>&1 || true
fi
exit 0
EOF
chmod +x "$PKG_SCRIPTS/postinstall"

INSTALLER_IDENTITY="${APPLE_INSTALLER_IDENTITY:-}"
if [[ -z "$INSTALLER_IDENTITY" ]]; then
  INSTALLER_IDENTITY="$(security find-identity -v 2>/dev/null | sed -n 's/.*"\(Developer ID Installer: [^"]*\)".*/\1/p' | head -n 1 || true)"
fi

PKG_ARGS=(
  --root "$PKG_ROOT"
  --scripts "$PKG_SCRIPTS"
  --identifier "com.macfiles.app"
  --version "$VERSION"
  --install-location "/"
)
if [[ -n "$INSTALLER_IDENTITY" ]]; then
  echo "==> Signing installer package with ${INSTALLER_IDENTITY}..."
  PKG_ARGS+=(--sign "$INSTALLER_IDENTITY" --timestamp)
fi

pkgbuild "${PKG_ARGS[@]}" "$PKG_OUT" >/dev/null

rm -rf "$PKG_ROOT" "$PKG_SCRIPTS"
echo "==> Created macOS installer package: $PKG_OUT"
