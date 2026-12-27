#!/usr/bin/env bash
# Build OpenIDM.app (+ .dmg) for macOS. Run on a Mac (Apple Silicon or Intel).
# Usage: ./build-macos.sh [target]   target: aarch64-apple-darwin | x86_64-apple-darwin | universal-apple-darwin
set -euo pipefail
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/target"  # .cargo/config.toml points at a Windows path
TARGET="${1:-$(rustc -vV | sed -n 's/host: //p')}"
HOST_ARCH="$(uname -m)"
if [ "$HOST_ARCH" = "arm64" ]; then
  HOST_BIN_ARCH="arm64"
else
  HOST_BIN_ARCH="x64"
fi

case "$TARGET" in
  aarch64-apple-darwin)
    BIN_ARCH="arm64"
    NODE_SHA256="3c50870c74752340f1413be9b5005f1b1d71dbbe8e1a890a9425568614a75b5b"
    ;;
  x86_64-apple-darwin)
    BIN_ARCH="x64"
    NODE_SHA256="c31d8e8e0312aa534472f9bbc08745cc00df11ec32038a29a52c34a486478741"
    ;;
  universal-apple-darwin)
    BIN_ARCH="$HOST_BIN_ARCH"
    if [ "$BIN_ARCH" = "arm64" ]; then
      NODE_SHA256="3c50870c74752340f1413be9b5005f1b1d71dbbe8e1a890a9425568614a75b5b"
    else
      NODE_SHA256="c31d8e8e0312aa534472f9bbc08745cc00df11ec32038a29a52c34a486478741"
    fi
    ;;
  *)
    echo "Target tidak didukung: $TARGET" >&2
    exit 1
    ;;
esac

NODE_VERSION="v22.24.0"
FFMPEG_TAG="b6.1.1"
VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"

if [ "$TARGET" = "universal-apple-darwin" ]; then
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
else
  rustup target add "$TARGET" 2>/dev/null || true
fi

# Generate macOS icons from the extension icon (sips/iconutil ship with macOS).
mkdir -p src-tauri/icons OpenIDM.iconset
SRC=browser-extension/icons/icon128.png
sips -z 32 32 "$SRC" --out src-tauri/icons/32x32.png >/dev/null
sips -z 128 128 "$SRC" --out src-tauri/icons/128x128.png >/dev/null
sips -z 256 256 "$SRC" --out src-tauri/icons/128x128@2x.png >/dev/null
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$SRC" --out "OpenIDM.iconset/icon_${size}x${size}.png" >/dev/null
  sips -z $((size*2)) $((size*2)) "$SRC" --out "OpenIDM.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns OpenIDM.iconset -o src-tauri/icons/icon.icns
rm -rf OpenIDM.iconset

cargo test -p openidm-core -p openidm-host -p openidm

if [ "$TARGET" = "universal-apple-darwin" ]; then
  cargo build --release -p openidm-host --target aarch64-apple-darwin
  cargo build --release -p openidm-host --target x86_64-apple-darwin
  mkdir -p "target/$TARGET/release"
  lipo -create \
    "target/aarch64-apple-darwin/release/openidm-host" \
    "target/x86_64-apple-darwin/release/openidm-host" \
    -output "target/$TARGET/release/openidm-host"
else
  cargo build --release -p openidm-host --target "$TARGET"
fi

# Tauri CLI (install once): cargo install tauri-cli --version '^2'
if ! cargo tauri --version >/dev/null 2>&1; then
  cargo install tauri-cli --version '^2' --locked
fi

# Build .app only; package .dmg after helpers and signing are in place.
cargo tauri build --target "$TARGET" --bundles app

APP="target/$TARGET/release/bundle/macos/OpenIDM.app"
test -d "$APP"

# Native-messaging host must sit next to the app binary.
cp "target/$TARGET/release/openidm-host" "$APP/Contents/MacOS/openidm-host"
chmod +x "$APP/Contents/MacOS/openidm-host"

# Standalone video helpers and browser extension inside the bundle (no Homebrew dylib dependencies).
BIN_DIR="$APP/Contents/Resources/bin"
mkdir -p "$BIN_DIR" "$APP/Contents/Resources/browser-extension"
cp -R browser-extension/* "$APP/Contents/Resources/browser-extension/"

curl_dl() {
  curl -fSL --retry 3 --retry-delay 2 -o "$2" "$1"
}

echo "Mengunduh helper standalone (${BIN_ARCH})..."
curl_dl "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos" "$BIN_DIR/yt-dlp"
curl_dl "https://github.com/eugeneware/ffmpeg-static/releases/download/${FFMPEG_TAG}/ffmpeg-darwin-${BIN_ARCH}" "$BIN_DIR/ffmpeg"
curl_dl "https://github.com/eugeneware/ffmpeg-static/releases/download/${FFMPEG_TAG}/ffprobe-darwin-${BIN_ARCH}" "$BIN_DIR/ffprobe"

NODE_TMP="$(mktemp -d)"
trap 'rm -rf "$NODE_TMP"' EXIT
NODE_TAR="node-${NODE_VERSION}-darwin-${BIN_ARCH}.tar.gz"
curl_dl "https://nodejs.org/dist/${NODE_VERSION}/${NODE_TAR}" "$NODE_TMP/$NODE_TAR"
echo "${NODE_SHA256}  ${NODE_TMP}/${NODE_TAR}" | shasum -a 256 -c -
tar -xzf "$NODE_TMP/$NODE_TAR" -C "$NODE_TMP"
cp "$NODE_TMP/node-${NODE_VERSION}-darwin-${BIN_ARCH}/bin/node" "$BIN_DIR/node"
rm -rf "$NODE_TMP"
trap - EXIT

chmod +x "$BIN_DIR/yt-dlp" "$BIN_DIR/ffmpeg" "$BIN_DIR/ffprobe" "$BIN_DIR/node"

# Verify binaries do not dynamically link to Homebrew or /usr/local.
echo "Memeriksa dependensi dinamis (otool -L)..."
for bin in \
  "$APP/Contents/MacOS/OpenIDM" \
  "$APP/Contents/MacOS/openidm-host" \
  "$BIN_DIR/ffmpeg" \
  "$BIN_DIR/ffprobe" \
  "$BIN_DIR/node"; do
  if otool -L "$bin" | grep -qE '/opt/homebrew/|/usr/local/'; then
    echo "ERROR: $bin masih terhubung ke dylib eksternal:" >&2
    otool -L "$bin" >&2
    exit 1
  fi
done

if [ "$BIN_ARCH" = "$HOST_BIN_ARCH" ]; then
  echo "Menjalankan smoke test helper..."
  "$BIN_DIR/yt-dlp" --version
  "$BIN_DIR/ffmpeg" -version | head -n 1
  "$BIN_DIR/ffprobe" -version | head -n 1
  "$BIN_DIR/node" --version
fi

# Strip extended attributes and ad-hoc sign after adding files.
xattr -cr "$APP" || true
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"

# Build DMG after bundling helpers and signing OpenIDM.app.
DMG_DIR="target/$TARGET/release/bundle/dmg"
mkdir -p "$DMG_DIR"
DMG_OUT="$DMG_DIR/OpenIDM_${VERSION}_${BIN_ARCH}.dmg"
rm -f "$DMG_OUT"
DMG_STAGE="$(mktemp -d)"
trap 'rm -rf "$DMG_STAGE"' EXIT
cp -R "$APP" "$DMG_STAGE/OpenIDM.app"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create -volname "OpenIDM" -srcfolder "$DMG_STAGE" -ov -format UDZO "$DMG_OUT"
rm -rf "$DMG_STAGE"
trap - EXIT

echo "Selesai: $APP"
echo "DMG: $DMG_OUT"
