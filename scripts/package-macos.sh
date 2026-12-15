#!/usr/bin/env bash
# Build an unsigned, portable macOS arm64 release archive.
#
# The archive is named DevBridge-<version>-macos-arm64.zip and contains
# DevBridge.app at its root. It is the release asset consumed by the updater.
#
# Usage:
#   ./scripts/package-macos.sh
#   DEBRIDGE_VERSION=0.2.0 DEBRIDGE_SKIP_BUILD=1 ./scripts/package-macos.sh
#
# Environment:
#   DEBRIDGE_VERSION     Version to embed and use in the asset name
#                        (default: the package version in Cargo.toml)
#   DEBRIDGE_BUILD       CFBundleVersion build number (default: UTC timestamp)
#   DEBRIDGE_APP_NAME    App bundle name without the .app suffix (default: DevBridge)
#   DEBRIDGE_DIST        Output directory (default: <repo>/dist)
#   DEBRIDGE_SKIP_BUILD  Set to 1 to package an existing target/release/devbridge
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

APP_NAME="${DEBRIDGE_APP_NAME:-DevBridge}"
EXE="devbridge"
BUNDLE_ID="${DEBRIDGE_BUNDLE_ID:-com.trojanmartin.devbridge}"
CARGO_VERSION="$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)"

if [[ "$APP_NAME" != "DevBridge" ]]; then
  echo "warning: the release artifact contract expects DevBridge.app; packaging $APP_NAME.app" >&2
fi

VERSION="${DEBRIDGE_VERSION:-}"
if [[ -z "$VERSION" ]]; then
  VERSION="$CARGO_VERSION"
fi
if [[ -z "$VERSION" ]]; then
  echo "error: could not determine the DevBridge version; set DEBRIDGE_VERSION or add one to Cargo.toml" >&2
  exit 1
fi
if [[ -n "$CARGO_VERSION" && "$VERSION" != "$CARGO_VERSION" ]]; then
  echo "warning: DEBRIDGE_VERSION ($VERSION) differs from Cargo.toml ($CARGO_VERSION); the binary will still report the Cargo.toml version" >&2
fi

BUILD_NUMBER="${DEBRIDGE_BUILD:-$(date -u +%Y%m%d%H%M)}"
DIST="${DEBRIDGE_DIST:-dist}"
case "$DIST" in
  /*) ;;
  *) DIST="$ROOT/$DIST" ;;
esac

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
case "$TARGET_DIR" in
  /*) ;;
  *) TARGET_DIR="$ROOT/$TARGET_DIR" ;;
esac

APP="$DIST/$APP_NAME.app"
# The asset name is part of the updater contract and intentionally does not
# follow DEBRIDGE_APP_NAME; release builds use the default DevBridge bundle.
ZIP="$DIST/DevBridge-$VERSION-macos-arm64.zip"
BINARY="$TARGET_DIR/release/$EXE"

if [[ "${DEBRIDGE_SKIP_BUILD:-0}" != "1" ]]; then
  export PATH="$HOME/.cargo/bin:$PATH"
  echo "Building $EXE $VERSION"
  cargo build --release --locked
fi

if [[ ! -f "$BINARY" ]]; then
  echo "error: release binary not found at $BINARY" >&2
  echo "       build it with: cargo build --release --locked" >&2
  exit 1
fi
if [[ ! -x "$BINARY" ]]; then
  echo "error: release binary at $BINARY is not executable" >&2
  exit 1
fi

if ! command -v ditto >/dev/null 2>&1; then
  echo "error: ditto is required to create the macOS zip" >&2
  exit 1
fi
if ! command -v plutil >/dev/null 2>&1; then
  echo "error: plutil is required to validate Info.plist" >&2
  exit 1
fi

mkdir -p "$DIST"
rm -rf "$APP" "$ZIP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$BINARY" "$APP/Contents/MacOS/$EXE"
cp assets/icon.icns "$APP/Contents/Resources/icon.icns"
printf 'APPL????' > "$APP/Contents/PkgInfo"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>$APP_NAME</string>
  <key>CFBundleExecutable</key>
  <string>$EXE</string>
  <key>CFBundleIconFile</key>
  <string>icon</string>
  <key>CFBundleIdentifier</key>
  <string>$BUNDLE_ID</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>$APP_NAME</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleVersion</key>
  <string>$BUILD_NUMBER</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>LSMultipleInstancesProhibited</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSHumanReadableCopyright</key>
  <string>© $(date +%Y) trojanmartin</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key>
      <string>$BUNDLE_ID</string>
      <key>CFBundleURLSchemes</key>
      <array>
        <string>devbridge</string>
        <string>https</string>
        <string>http</string>
      </array>
    </dict>
  </array>
</dict>
</plist>
PLIST

plutil -lint "$APP/Contents/Info.plist" >/dev/null

if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "$APP" >/dev/null
  codesign --verify --deep --strict "$APP"
else
  echo "warning: codesign not found; the app will be unsigned" >&2
fi

ditto -c -k --norsrc --keepParent "$APP" "$ZIP"

if command -v unzip >/dev/null 2>&1; then
  entries="$(unzip -Z1 "$ZIP")"
  if ! printf '%s\n' "$entries" | grep -Fxq "$APP_NAME.app/Contents/Info.plist"; then
    echo "error: $ZIP does not contain $APP_NAME.app at its root" >&2
    exit 1
  fi
fi

# Packaging/signing can make Launch Services discover the dist bundle. Drop that registration so
# the dist artifact never becomes the active devbridge:// handler over an installed app.
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [[ -x "$LSREGISTER" ]]; then
  "$LSREGISTER" -u "$APP" >/dev/null 2>&1 || true
fi

echo "$ZIP"
