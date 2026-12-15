#!/usr/bin/env bash
# Build an unsigned macOS developer-beta app bundle and zip.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

VERSION="${DEBRIDGE_VERSION:-$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)}"
BUILD_NUMBER="${DEBRIDGE_BUILD:-$(date +%Y%m%d%H%M)}"
APP_NAME="${DEBRIDGE_APP_NAME:-DevBridge}"
EXE="devbridge"
BUNDLE_ID="${DEBRIDGE_BUNDLE_ID:-com.trojanmartin.devbridge}"
DIST="$ROOT/dist"
APP="$DIST/$APP_NAME.app"
STAGE="$DIST/$APP_NAME-$VERSION-dev-beta"
ZIP="$DIST/$APP_NAME-$VERSION-dev-beta-macos.zip"

cargo build --release --locked

rm -rf "$APP" "$STAGE" "$ZIP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$STAGE"
cp "target/release/$EXE" "$APP/Contents/MacOS/$EXE"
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

cat > "$STAGE/README-DEV-BETA.txt" <<'TEXT'
DevBridge developer beta
========================

Requirements
------------
- macOS 13 or newer
- Azure DevOps access through either the Azure CLI (`az login`) or a personal
  access token saved in Settings -> Connections
  Homebrew: brew install azure-cli
- Jira (optional): configure an API token in Settings -> Connections

Install
-------
1. Move DevBridge.app to /Applications.
2. This beta is unsigned. If Gatekeeper blocks it, either right-click the app
   and choose Open, or run:
     xattr -dr com.apple.quarantine /Applications/DevBridge.app
3. Launch DevBridge and connect an Azure DevOps organization.
4. Run `az login` in Terminal, or save a personal access token in Settings -> Connections.

The app reads Azure DevOps only through its REST API and keeps its cache in
/Users/<you>/Library/Application Support/devbridge.
TEXT

cp -R "$APP" "$STAGE/$APP_NAME.app"
ditto -c -k --norsrc --keepParent "$STAGE" "$ZIP"

# Packaging/copying can make Launch Services discover dist bundles. Unregister the produced
# artifacts so a dist build never becomes the active devbridge:// handler over an installed app.
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [[ -x "$LSREGISTER" ]]; then
  "$LSREGISTER" -u "$APP" >/dev/null 2>&1 || true
  "$LSREGISTER" -u "$STAGE/$APP_NAME.app" >/dev/null 2>&1 || true
fi

(
  cd "$DIST"
  shasum -a 256 "$(basename "$ZIP")" > "$(basename "$ZIP").sha256"
)

echo
echo "Built unsigned developer beta:"
echo "  $APP"
echo "  $ZIP"
echo "  $ZIP.sha256"
echo
echo "This build is not code-signed or notarized. Read $STAGE/README-DEV-BETA.txt before sharing it."
