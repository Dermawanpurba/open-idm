#!/usr/bin/env bash
# Build OpenIDM.app (+ .dmg) for macOS. Run on a Mac (Apple Silicon or Intel).
# Usage: ./build-macos.sh [target]   target: aarch64-apple-darwin | x86_64-apple-darwin | universal-apple-darwin
set -euo pipefail
cd "$(dirname "$0")"
export CARGO_TARGET_DIR="$PWD/target"  # .cargo/config.toml points at a Windows path
TARGET="${1:-$(rustc -vV | sed -n 's/host: //p')}"
rustup target add "$TARGET" 2>/dev/null || true
if [ "$TARGET" = "universal-apple-darwin" ]; then
  rustup target add aarch64-apple-darwin x86_64-apple-darwin
fi

# Generate macOS icons from the extension icon (sips/iconutil ship with macOS).
mkdir -p src-tauri/icons OpenIDM.iconset
SRC=browser-extension/icons/icon128.png
sips -z 32 32 "$SRC" --out src-tauri/icons/32x32.png >/dev/null
sips -z 128 128 "$SRC" --out src-tauri/icons/128x128.png >/dev/null
sips -z 256 256 "$SRC" --out src-tauri/icons/128x128@2x.png >/dev/null
for size in 16 32 128 256 512; do
  sips -z $size $size "$SRC" --out "OpenIDM.iconset/icon_${size}x${size}.png" >/dev/null
  sips -z $((size*2)) $((size*2)) "$SRC" --out "OpenIDM.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns OpenIDM.iconset -o src-tauri/icons/icon.icns
rm -rf OpenIDM.iconset

cargo test -p openidm-core -p openidm-host
cargo build --release -p openidm-host --target "$TARGET"

# Tauri CLI (install once): cargo install tauri-cli --version '^2'
if ! cargo tauri --version >/dev/null 2>&1; then
  cargo install tauri-cli --version '^2' --locked
fi
cargo tauri build --target "$TARGET" --bundles app,dmg

APP="target/$TARGET/release/bundle/macos/OpenIDM.app"
# Native-messaging host must sit next to the app binary.
cp "target/$TARGET/release/openidm-host" "$APP/Contents/MacOS/openidm-host"
# Video helpers inside the bundle (app also falls back to PATH/Homebrew).
mkdir -p "$APP/Contents/Resources/bin" "$APP/Contents/Resources/browser-extension"
cp -R browser-extension/* "$APP/Contents/Resources/browser-extension/"
ARCH="$(uname -m)"
if [ ! -f "$APP/Contents/Resources/bin/yt-dlp" ]; then
  curl -L --fail -o "$APP/Contents/Resources/bin/yt-dlp" \
    https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos
  chmod +x "$APP/Contents/Resources/bin/yt-dlp"
fi
for tool in ffmpeg node; do
  if command -v "$tool" >/dev/null 2>&1; then
    cp "$(command -v "$tool")" "$APP/Contents/Resources/bin/$tool" || true
  else
    echo "Peringatan: $tool tidak ditemukan; pasang dengan: brew install $tool" >&2
  fi
done
# Re-sign ad-hoc after adding files (unsigned builds need right-click > Open once).
codesign --force --deep --sign - "$APP" || true
echo "Selesai: $APP"
echo "DMG: target/$TARGET/release/bundle/dmg/"
