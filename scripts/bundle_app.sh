#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_NAME="MacFiles"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT_DIR/Cargo.toml" | head -n 1)"
BUNDLE_DIR="$ROOT_DIR/target/bundle/${APP_NAME}.app"
CONTENTS_DIR="$BUNDLE_DIR/Contents"
MACOS_DIR="$CONTENTS_DIR/MacOS"
RESOURCES_DIR="$CONTENTS_DIR/Resources"
ICONSET_DIR="$ROOT_DIR/target/bundle/${APP_NAME}.iconset"
BASE_PNG="$ROOT_DIR/target/bundle/${APP_NAME}_1024.png"

if [[ "${1:-}" != "--skip-build" ]]; then
  echo "==> Building release binary..."
  cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi

echo "==> Assembling ${BUNDLE_DIR}..."
rm -rf "$BUNDLE_DIR" "$ICONSET_DIR" "$BASE_PNG"
mkdir -p "$MACOS_DIR" "$RESOURCES_DIR" "$ICONSET_DIR"

cp "$ROOT_DIR/target/release/macfiles" "$MACOS_DIR/macfiles"
chmod +x "$MACOS_DIR/macfiles"

echo "==> Generating Liquid Glass MacFiles app icon (.icns)..."
python3 - "$BASE_PNG" <<'PYEOF'
import math, struct, sys, zlib

out_path = sys.argv[1]
size = 1024

def clamp(v, lo=0.0, hi=1.0):
    return lo if v < lo else (hi if v > hi else v)

def smoothstep(e0, e1, x):
    t = clamp((x - e0) / (e1 - e0))
    return t * t * (3.0 - 2.0 * t)

def sd_rounded_box(px, py, bx, by, r):
    qx = abs(px) - bx + r
    qy = abs(py) - by + r
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r

raw = bytearray()
inv_s = 2.0 / (size - 1)

for y in range(size):
    raw.append(0)
    ny = y * inv_s - 1.0
    for x in range(size):
        nx = x * inv_s - 1.0

        # Apple superellipse squircle
        r_sq = (abs(nx) ** 5 + abs(ny) ** 5) ** 0.2
        if r_sq > 0.915:
            raw.extend((0, 0, 0, 0))
            continue

        edge_alpha = 1.0 - smoothstep(0.901, 0.915, r_sq)
        ty = (ny + 1.0) * 0.5
        tx = (nx + 1.0) * 0.5

        # Deep sapphire-teal-emerald Liquid Glass matching MacSuites family
        r = 12.0 + 24.0 * (1.0 - ty) + 18.0 * (1.0 - tx)
        g = 46.0 + 74.0 * (1.0 - ty) + 46.0 * tx
        b = 96.0 + 112.0 * (1.0 - ty) + 38.0 * (1.0 - tx)

        # Dual luminous aurora blooms (cyan top-left + emerald bottom-right)
        d1 = math.hypot(nx + 0.34, ny + 0.36)
        d2 = math.hypot(nx - 0.34, ny - 0.30)
        g1 = math.exp(-d1 * d1 * 3.0)
        g2 = math.exp(-d2 * d2 * 2.8)
        r += 42.0 * g1 + 24.0 * g2
        g += 175.0 * g1 + 165.0 * g2
        b += 245.0 * g1 + 130.0 * g2

        # Glass top specular sheen & rim light
        sheen = smoothstep(0.14, -0.86, ny) * 0.19
        r += 220.0 * sheen
        g += 242.0 * sheen
        b += 255.0 * sheen

        if r_sq > 0.835:
            rim = max(0.0, 1.0 - abs(r_sq - 0.878) / 0.032)
            rim_bias = 0.42 + 0.58 * max(0.0, -ny * 0.85 - nx * 0.25)
            rim_s = rim * rim_bias
            r += 185.0 * rim_s
            g += 230.0 * rim_s
            b += 255.0 * rim_s

        # Back folder tab (frosted glass)
        d_tab = sd_rounded_box(nx + 0.22, ny + 0.26, 0.24, 0.10, 0.055)
        d_back = sd_rounded_box(nx, ny + 0.06, 0.48, 0.28, 0.095)
        d_back_all = min(d_tab, d_back)
        back_a = 1.0 - smoothstep(-0.008, 0.008, d_back_all)
        if back_a > 0.0:
            r = r * (1.0 - back_a * 0.52) + 195.0 * (back_a * 0.52)
            g = g * (1.0 - back_a * 0.52) + 230.0 * (back_a * 0.52)
            b = b * (1.0 - back_a * 0.52) + 255.0 * (back_a * 0.52)

        # Drop shadow under front folder plate
        d_sh = sd_rounded_box(nx, ny - 0.14, 0.48, 0.28, 0.095)
        if d_sh < 0.09:
            sh = (1.0 - smoothstep(-0.02, 0.09, d_sh)) * 0.34
            r *= (1.0 - sh)
            g *= (1.0 - sh)
            b *= (1.0 - sh)

        # Front Liquid Glass folder plate
        d_front = sd_rounded_box(nx, ny - 0.10, 0.48, 0.28, 0.095)
        front_a = 1.0 - smoothstep(-0.008, 0.008, d_front)
        if front_a > 0.0:
            top_lit = smoothstep(0.38, -0.22, ny)
            fr = 216.0 + 36.0 * top_lit
            fg = 236.0 + 18.0 * top_lit
            fb = 252.0
            r = r * (1.0 - front_a * 0.84) + fr * (front_a * 0.84)
            g = g * (1.0 - front_a * 0.84) + fg * (front_a * 0.84)
            b = b * (1.0 - front_a * 0.84) + fb * (front_a * 0.84)

        # Glowing bi-directional bridge transfer bars inside front plate
        bars = [
            (-0.06, 0.03, 0.22, 0.036, (37, 99, 235)),
            ( 0.06, 0.17, 0.22, 0.036, (16, 185, 129)),
        ]
        for bx, by, bw, bh, (cr, cg, cb) in bars:
            d_bar = sd_rounded_box(nx - bx, ny - by, bw, bh, 0.032)
            bar_a = 1.0 - smoothstep(-0.006, 0.006, d_bar)
            if bar_a > 0.0:
                r = r * (1.0 - bar_a) + cr * bar_a
                g = g * (1.0 - bar_a) + cg * bar_a
                b = b * (1.0 - bar_a) + cb * bar_a

        raw.extend((
            int(clamp(r / 255.0) * 255.0),
            int(clamp(g / 255.0) * 255.0),
            int(clamp(b / 255.0) * 255.0),
            int(edge_alpha * 255.0),
        ))

def png_chunk(tag, data):
    return (
        struct.pack(">I", len(data))
        + tag
        + data
        + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
    )

ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
idat = zlib.compress(bytes(raw), 6)
with open(out_path, "wb") as f:
    f.write(b"\x89PNG\r\n\x1a\n")
    f.write(png_chunk(b"IHDR", ihdr))
    f.write(png_chunk(b"IDAT", idat))
    f.write(png_chunk(b"IEND", b""))
PYEOF

for px in 16 32 128 256 512; do
  sips -z "$px" "$px" "$BASE_PNG" --out "$ICONSET_DIR/icon_${px}x${px}.png" >/dev/null
  px2=$((px * 2))
  sips -z "$px2" "$px2" "$BASE_PNG" --out "$ICONSET_DIR/icon_${px}x${px}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET_DIR" -o "$RESOURCES_DIR/AppIcon.icns"
rm -rf "$ICONSET_DIR" "$BASE_PNG"

cat > "$CONTENTS_DIR/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>MacFiles</string>
    <key>CFBundleExecutable</key>
    <string>macfiles</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>com.macfiles.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>MacFiles</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSAppleEventsUsageDescription</key>
    <string>MacFiles uses AppleScript automation to open Terminal, iTerm2, Warp, Ghostty, or Claude Code in your chosen project directory.</string>
</dict>
</plist>
EOF

SIGN_IDENTITY="${APPLE_SIGN_IDENTITY:-}"
if [[ -z "$SIGN_IDENTITY" ]]; then
  SIGN_IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Developer ID Application: [^"]*\)".*/\1/p' | head -n 1 || true)"
fi

if [[ -n "$SIGN_IDENTITY" ]]; then
  echo "==> Code-signing ${BUNDLE_DIR} with ${SIGN_IDENTITY}..."
  codesign --force --deep --options runtime --timestamp --sign "$SIGN_IDENTITY" "$BUNDLE_DIR"
else
  echo "==> Ad-hoc code-signing ${BUNDLE_DIR}..."
  codesign --force --deep --sign - "$BUNDLE_DIR" >/dev/null 2>&1 || true
fi
echo "==> Built ${BUNDLE_DIR} (v${VERSION})"
