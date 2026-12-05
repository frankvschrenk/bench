#!/usr/bin/env bash
# Baut die Bench im Release-Modus und packt sie als macOS-App:
#   target/release/bundle/Bench.app
# bench-mcp (stdio-Brücke für Claude Desktop) liegt mit in Contents/MacOS.
# Signiert mit dem ersten Entwicklerzertifikat im Schlüsselbund (SIGN_ID überschreibt),
# sonst ad-hoc. Mit festem Zertifikat behalten macOS-Freigaben (Bildschirmaufnahme,
# Bedienungshilfen) auch nach einem Neubau ihre Gültigkeit; ad-hoc gilt jede
# Freigabe nur für genau den einen Build.
# Optional: ZIP=1 legt daneben ein zip für Artefakte/Releases an.
set -euo pipefail

cd "$(dirname "$0")/.."
NAME="Bench"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
BUNDLE="target/release/bundle/$NAME.app"

cargo build --release --locked --workspace

rm -rf "$BUNDLE"
mkdir -p "$BUNDLE/Contents/MacOS" "$BUNDLE/Contents/Resources"
for bin in bench bench-mcp; do
  cp "target/release/$bin" "$BUNDLE/Contents/MacOS/$bin"
done
cp assets/icon.icns "$BUNDLE/Contents/Resources/icon.icns"
cat > "$BUNDLE/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>com.onisin.bench</string>
  <key>CFBundleExecutable</key><string>bench</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSScreenCaptureUsageDescription</key><string>Bench nimmt auf Wunsch Bildschirmfotos auf, damit der Assistent Oberflächen prüfen kann.</string>
</dict>
</plist>
PLIST

SIGN_ID="${SIGN_ID:-$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development[^"]*\)".*/\1/p' | head -n1)}"
codesign --force --deep --sign "${SIGN_ID:--}" "$BUNDLE"
echo "signiert: ${SIGN_ID:-ad-hoc}"
echo "fertig: $BUNDLE"

if [ "${ZIP:-0}" = "1" ]; then
  (cd target/release/bundle && ditto -c -k --keepParent "$NAME.app" bench-macos-arm64.zip)
  echo "zip: target/release/bundle/bench-macos-arm64.zip"
fi
