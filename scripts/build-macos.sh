#!/usr/bin/env bash
# Build a universal (arm64 + x86_64) Tradewind.app, a CLI binary and a DMG.
# Run on macOS with Xcode command line tools and rustup installed.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"(.*)".*/\1/')
OUT=dist
APP="$OUT/Tradewind.app"
export MACOSX_DEPLOYMENT_TARGET=11.0

rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
cargo build --release -p tw-app --target aarch64-apple-darwin
cargo build --release -p tw-app --target x86_64-apple-darwin

rm -rf "$OUT" && mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create \
  target/aarch64-apple-darwin/release/tradewind \
  target/x86_64-apple-darwin/release/tradewind \
  -output "$OUT/tradewind"
lipo -info "$OUT/tradewind"

cp "$OUT/tradewind" "$APP/Contents/MacOS/tradewind"
sed "s/__VERSION__/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
cp config/example.toml "$APP/Contents/Resources/example.toml"

# Ad-hoc signature (no Developer ID). Gatekeeper will ask the first time:
# right-click → Open, or `xattr -dr com.apple.quarantine Tradewind.app`.
codesign --force --deep --sign - "$APP"
codesign --verify --verbose "$APP"

(cd "$OUT" && zip -qry "Tradewind-$VERSION-macos-universal.zip" Tradewind.app tradewind)
hdiutil create -volname Tradewind -srcfolder "$APP" -ov -format UDZO "$OUT/Tradewind-$VERSION.dmg" >/dev/null
ls -lh "$OUT"
