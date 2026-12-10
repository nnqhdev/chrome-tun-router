#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT_DIR"

UNIVERSAL=false
if [[ "${1:-}" == "--universal" ]]; then
  UNIVERSAL=true
fi

VERSION="${VERSION:-0.1.0}"
APP_NAME="Chrome TUN Router"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/$APP_NAME.app"
DMG_STAGE="$DIST_DIR/dmg-stage"

mkdir -p "$DIST_DIR"
rm -rf "$APP_DIR" "$DMG_STAGE"

if [[ "$UNIVERSAL" == "true" ]]; then
  echo "[1/4] Building macOS Universal binaries (arm64 + x86_64)..."
  rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null 2>&1 || true
  cargo build --release --workspace --target aarch64-apple-darwin
  cargo build --release --workspace --target x86_64-apple-darwin

  mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
  lipo -create \
    "$ROOT_DIR/target/aarch64-apple-darwin/release/router-gui" \
    "$ROOT_DIR/target/x86_64-apple-darwin/release/router-gui" \
    -output "$APP_DIR/Contents/MacOS/router-gui"
  lipo -create \
    "$ROOT_DIR/target/aarch64-apple-darwin/release/router-daemon" \
    "$ROOT_DIR/target/x86_64-apple-darwin/release/router-daemon" \
    -output "$APP_DIR/Contents/MacOS/router-daemon"
  DMG_OUT="$DIST_DIR/Chrome-TUN-Router-macOS-Universal.dmg"
else
  ARCH="$(uname -m)"
  echo "[1/4] Building macOS native binaries ($ARCH)..."
  cargo build --release --workspace
  mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
  cp "$ROOT_DIR/target/release/router-gui" "$APP_DIR/Contents/MacOS/router-gui"
  cp "$ROOT_DIR/target/release/router-daemon" "$APP_DIR/Contents/MacOS/router-daemon"
  DMG_OUT="$DIST_DIR/Chrome-TUN-Router-macOS-${ARCH}.dmg"
fi

chmod +x "$APP_DIR/Contents/MacOS/router-gui" "$APP_DIR/Contents/MacOS/router-daemon"
cp "$ROOT_DIR/assets/AppIcon.icns" "$APP_DIR/Contents/Resources/AppIcon.icns"

echo "[2/4] Writing Info.plist (version $VERSION)..."
cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>Chrome TUN Router</string>
    <key>CFBundleExecutable</key>
    <string>router-gui</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>local.chrome-tun-router.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Chrome TUN Router</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
EOF

echo "[3/4] Ad-hoc signing & verifying .app bundle..."
codesign --force --deep --sign - "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

echo "[4/4] Creating compressed DMG at $DMG_OUT..."
mkdir -p "$DMG_STAGE"
cp -R "$APP_DIR" "$DMG_STAGE/"
ln -s /Applications "$DMG_STAGE/Applications"
rm -f "$DMG_OUT"
hdiutil create \
  -volname "$APP_NAME" \
  -srcfolder "$DMG_STAGE" \
  -ov \
  -format UDZO \
  "$DMG_OUT"
rm -rf "$DMG_STAGE"

echo "Done:"
echo "  App: $APP_DIR"
echo "  DMG: $DMG_OUT"
