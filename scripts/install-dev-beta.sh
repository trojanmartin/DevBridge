#!/usr/bin/env bash
# Build and install/update the unsigned developer beta in ~/Applications.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

APP_NAME="${DEBRIDGE_APP_NAME:-DevBridge Beta}"
BUNDLE_ID="${DEBRIDGE_BUNDLE_ID:-com.trojanmartin.devbridge.beta}"
INSTALL_DIR="${DEBRIDGE_INSTALL_DIR:-$HOME/Applications}"
DEST="$INSTALL_DIR/$APP_NAME.app"
EXE="devbridge"
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
LAUNCH=1

for arg in "$@"; do
  case "$arg" in
    --no-launch) LAUNCH=0 ;;
    -h|--help)
      echo "Usage: $0 [--no-launch]"
      echo "Installs $APP_NAME to $INSTALL_DIR."
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

DEBRIDGE_APP_NAME="$APP_NAME" \
DEBRIDGE_BUNDLE_ID="$BUNDLE_ID" \
  "$ROOT/scripts/build-dev-beta.sh"

SOURCE="$ROOT/dist/$APP_NAME.app"
if [[ ! -d "$SOURCE" ]]; then
  echo "Build did not produce $SOURCE" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR"

# Quit only the installed beta, not a future production DevBridge.app.
if pgrep -f "$DEST/Contents/MacOS/$EXE" >/dev/null 2>&1; then
  osascript -e "tell application id \"$BUNDLE_ID\" to quit" >/dev/null 2>&1 || true
  for _ in {1..30}; do
    pgrep -f "$DEST/Contents/MacOS/$EXE" >/dev/null 2>&1 || break
    sleep 0.2
  done
  if pgrep -f "$DEST/Contents/MacOS/$EXE" >/dev/null 2>&1; then
    pkill -TERM -f "$DEST/Contents/MacOS/$EXE" || true
    sleep 1
  fi
  if pgrep -f "$DEST/Contents/MacOS/$EXE" >/dev/null 2>&1; then
    pkill -KILL -f "$DEST/Contents/MacOS/$EXE" || true
    sleep 1
  fi
fi

STAGE="$INSTALL_DIR/.$APP_NAME.installing.$$"
BACKUP="$INSTALL_DIR/.$APP_NAME.previous"
rm -rf "$STAGE" "$BACKUP"
ditto "$SOURCE" "$STAGE"

if [[ -e "$DEST" ]]; then
  mv "$DEST" "$BACKUP"
fi
if ! mv "$STAGE" "$DEST"; then
  if [[ -e "$BACKUP" ]]; then
    mv "$BACKUP" "$DEST"
  fi
  echo "Install failed; previous beta was restored." >&2
  exit 1
fi
rm -rf "$BACKUP"

# The archive is unsigned; avoid Gatekeeper's quarantine prompt for local builds.
xattr -dr com.apple.quarantine "$DEST" 2>/dev/null || true

# Unregister stale Launch Services entries for dist/ copies with this bundle id (including
# versioned dist/<name>-<version>-dev-beta/<name>.app trees) so they cannot beat the installed
# copy as the devbridge:// handler.
unregister_stale_dist_bundles() {
  [[ -x "$LSREGISTER" && -d "$ROOT/dist" ]] || return 0
  local dist="$ROOT/dist"
  local -a stale=()
  local candidate plist id line path current_path=""
  while IFS= read -r -d '' candidate; do
    plist="$candidate/Contents/Info.plist"
    [[ -f "$plist" ]] || continue
    id="$(/usr/bin/plutil -extract CFBundleIdentifier raw -o - "$plist" 2>/dev/null || true)"
    if [[ "$id" == "$BUNDLE_ID" ]]; then
      stale+=("$candidate")
    fi
  done < <(find "$dist" -type d -name '*.app' -prune -print0 2>/dev/null)
  # Launch Services prints path before identifier in each bundle record; remember the path
  # until its identifier line confirms this is our bundle id.
  while IFS= read -r line; do
    case "$line" in
      'bundle id:'*) current_path="" ;;
      'path:'*)
        path="${line#path:}"
        path="${path#"${path%%[![:space:]]*}"}"
        current_path="${path% (0x*)}"
        ;;
      'identifier:'*)
        id="${line#identifier:}"
        id="${id#"${id%%[![:space:]]*}"}"
        id="${id%% *}"
        if [[ "$id" == "$BUNDLE_ID" && -n "$current_path" ]]; then
          case "$current_path" in
            "$dist"/*) stale+=("$current_path") ;;
          esac
        fi
        current_path=""
        ;;
    esac
  done < <("$LSREGISTER" -dump 2>/dev/null || true)
  if [[ ${#stale[@]} -gt 0 ]]; then
    local unique
    while IFS= read -r unique; do
      [[ -n "$unique" ]] || continue
      "$LSREGISTER" -u "$unique" >/dev/null 2>&1 || true
      echo "Unregistered stale Launch Services bundle: $unique"
    done < <(printf '%s\n' "${stale[@]}" | awk '!seen[$0]++')
  fi
}
unregister_stale_dist_bundles

# Let Launch Services discover the freshly installed bundle and its devbridge:// scheme
# before the first `open devbridge://...`.
if [[ -x "$LSREGISTER" ]]; then
  "$LSREGISTER" -f "$DEST" >/dev/null 2>&1 || true
fi

if [[ "$LAUNCH" == "1" ]]; then
  open -n "$DEST"
fi

echo "Installed $APP_NAME at $DEST"
