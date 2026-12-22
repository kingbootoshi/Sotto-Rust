#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=15.0
identity="Sotto Dev Signing"
leaf=$(security find-identity -v -p codesigning | awk -v name="\"$identity\"" 'index($0,name) { print tolower($2) }')
[[ "$leaf" =~ ^[a-f0-9]{40}$ ]] || { echo "Need one valid $identity certificate" >&2; exit 1; }
requirement="identifier \"app.sotto.Sotto\" and certificate leaf = H\"$leaf\""
swift build -c release --force-resolved-versions --product SottoASR
cargo build --release --frozen --bin Sotto
mkdir -p .build/rust
stage=$(mktemp -d .build/rust/stage.XXXXXXXX)
app="$stage/Sotto.app"
contents="$app/Contents"
mkdir -p "$contents"/{MacOS,Resources,Frameworks}
cp target/release/Sotto "$contents/MacOS/"
cp scripts/Info.plist "$contents/"
cp scripts/AppIcon.icns "$contents/Resources/"
cp -R .build/release/FluidAudio_FluidAudio.bundle "$contents/Resources/"
cp .build/release/libSottoASR.dylib "$contents/Frameworks/"
codesign -f -s "$leaf" "$contents/Frameworks/libSottoASR.dylib"
codesign -f -s "$leaf" "$app"
codesign --verify --strict --deep -R="$requirement" "$app"
otool -L "$contents/MacOS/Sotto" | grep '@rpath/libSottoASR.dylib'
[[ ! -e .build/rust/Sotto.app ]] || trash .build/rust/Sotto.app
mv "$app" .build/rust/
rmdir "$stage"
echo "Built .build/rust/Sotto.app"
