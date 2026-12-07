#!/usr/bin/env bash
# Builds target/release/Ultira.app: a real macOS app bundle with its own name and icon.
# macOS only delivers notifications to bundled apps, so use this instead of `cargo run`
# when you want notifications. Usage: scripts/bundle-macos.sh [--install]
#   --install  also copies the bundle to /Applications, where the DMG installs it too
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release -p ultira-app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=target/release/Ultira.app
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/ultira "$app/Contents/MacOS/Ultira"

# Icon: draw once, scale into an iconset, pack as .icns.
swift scripts/icon.swift "$work/icon.png"
mkdir "$work/Ultira.iconset"
for s in 16 32 128 256 512; do
  sips -z $s $s "$work/icon.png" --out "$work/Ultira.iconset/icon_${s}x${s}.png" >/dev/null
  sips -z $((s * 2)) $((s * 2)) "$work/icon.png" --out "$work/Ultira.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$work/Ultira.iconset" -o "$app/Contents/Resources/Ultira.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>dev.ultira.Ultira</string>
  <key>CFBundleName</key><string>Ultira</string>
  <key>CFBundleDisplayName</key><string>Ultira</string>
  <key>CFBundleExecutable</key><string>Ultira</string>
  <key>CFBundleIconFile</key><string>Ultira</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist" >/dev/null

# Ad-hoc signature. Keychain access doesn't depend on it: tokens are read through Apple's
# /usr/bin/security, whose "Always Allow" survives rebuilds of Ultira.
codesign --force --deep --sign - "$app" 2>/dev/null

if [[ "${1:-}" == "--install" ]]; then
  rm -rf /Applications/Ultira.app
  cp -R "$app" /Applications/
  echo "Installed /Applications/Ultira.app — open it from Launchpad or Spotlight."
else
  echo "Built $app — start it with: open $app   (or rerun with --install)"
fi
