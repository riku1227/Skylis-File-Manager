#!/bin/bash
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
[[ "$(uname -s)" == Darwin ]] || { echo 'macOS is required.' >&2; exit 1; }
source "$ROOT/scripts/macos-signing.sh"
SIGNING_IDENTITY="$(skylis_signing_identity)"
PROFILE="${1:-debug}"
[[ "$PROFILE" == debug || "$PROFILE" == release ]] || { echo 'Usage: build-macos.sh [debug|release] [--launch]' >&2; exit 1; }
if ! command -v cargo >/dev/null; then
  [[ -f "$HOME/.cargo/env" ]] && source "$HOME/.cargo/env"
fi
command -v cargo >/dev/null || { echo 'Install Rust stable with official rustup (https://rustup.rs).' >&2; exit 1; }
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
xcrun --find clang >/dev/null
xcrun --find swiftc >/dev/null
xcrun --find metal >/dev/null || { echo 'Install the Xcode Metal Toolchain: xcodebuild -downloadComponent MetalToolchain' >&2; exit 1; }
METAL_CHECK="$(mktemp -d "${TMPDIR:-/tmp}/skylis-metal.XXXXXX")"
trap 'rm -rf "$METAL_CHECK"' EXIT
printf '#include <metal_stdlib>\n' > "$METAL_CHECK/check.metal"
xcrun -sdk macosx metal -c "$METAL_CHECK/check.metal" -o "$METAL_CHECK/check.air" || {
  echo 'Install the Xcode Metal Toolchain: xcodebuild -downloadComponent MetalToolchain' >&2; exit 1;
}
HOST="$(rustc -vV | sed -n 's/^host: //p')"
case "$HOST" in
  aarch64-apple-darwin) SWIFT_ARCH="arm64" ;;
  x86_64-apple-darwin) SWIFT_ARCH="x86_64" ;;
  *) echo "Unsupported macOS host target: $HOST" >&2; exit 1 ;;
esac
ARGS=(--locked -p explorer --target "$HOST")
[[ "$PROFILE" == release ]] && ARGS+=(--release)
cargo build "${ARGS[@]}"
# Cargo metadata resolves relative target directories and configured target-dir.
TARGET="$(cargo metadata --locked --no-deps --format-version 1 | /usr/bin/plutil -extract target_directory raw -o - -)"
# The app manifest inherits its version from workspace.package.
VERSION="$(awk '
  /^\[workspace\.package\]/ { workspace = 1; next }
  /^\[/ { workspace = 0 }
  workspace && /^version[[:space:]]*=/ { split($0, fields, "\""); print fields[2]; exit }
' "$ROOT/Cargo.toml")"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.+-]+)?$ ]] || {
  echo 'Could not read the Skylis workspace version.' >&2
  exit 1
}
# Apple requires a numeric bundle version even for Cargo prereleases.
BUNDLE_VERSION="${VERSION%%[+-]*}"
APP="$TARGET/$HOST/$PROFILE/Skylis.app"
APPEX="$APP/Contents/PlugIns/SkylisFinderSync.appex"
rm -rf "$APPEX"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$APPEX/Contents/MacOS"
cp "$TARGET/$HOST/$PROFILE/skylis" "$APP/Contents/MacOS/Skylis"
cp "$ROOT/packaging/macos/Info.plist" "$APP/Contents/Info.plist"
cp "$ROOT/apps/explorer/assets/branding/skylis.icns" "$APP/Contents/Resources/skylis.icns"
/usr/bin/plutil -replace CFBundleShortVersionString -string "$BUNDLE_VERSION" "$APP/Contents/Info.plist"
/usr/bin/plutil -replace CFBundleVersion -string "$BUNDLE_VERSION" "$APP/Contents/Info.plist"
/usr/bin/plutil -lint "$APP/Contents/Info.plist"

SWIFT_FLAGS=(
  -application-extension
  -target "${SWIFT_ARCH}-apple-macosx11.0"
  -Xlinker -e -Xlinker _NSExtensionMain
  -framework FinderSync
  -framework Cocoa
)
[[ "$PROFILE" == release ]] && SWIFT_FLAGS+=(-O)
xcrun -sdk macosx swiftc "${SWIFT_FLAGS[@]}"   "$ROOT/packaging/macos/finder-sync/FinderSync.swift"   -o "$APPEX/Contents/MacOS/SkylisFinderSync"
cp "$ROOT/packaging/macos/finder-sync/Info.plist" "$APPEX/Contents/Info.plist"
/usr/bin/plutil -replace CFBundleShortVersionString -string "$BUNDLE_VERSION" "$APPEX/Contents/Info.plist"
/usr/bin/plutil -replace CFBundleVersion -string "$BUNDLE_VERSION" "$APPEX/Contents/Info.plist"
/usr/bin/plutil -lint "$APPEX/Contents/Info.plist"

# Sign inside-out: extension first with App Sandbox entitlement, then host app.
/usr/bin/codesign --force --sign "$SIGNING_IDENTITY"   --entitlements "$ROOT/packaging/macos/finder-sync/SkylisFinderSync.entitlements"   "$APPEX"
/usr/bin/codesign --force --sign "$SIGNING_IDENTITY" "$APP"
/usr/bin/codesign --verify --deep --strict "$APP"
printf '%s\n' "$APP"
if [[ "${2:-}" == --launch ]]; then /usr/bin/open "$APP"; fi
