#!/usr/bin/env bash
# Builds the iPhone app (iphone/, docs/developers/iphone.md) with Xcode and XcodeGen.
#
#   tools/iphone.sh sim           # nori.app for a simulator; prints its path
#   tools/iphone.sh ipa           # build/iphone/nori-iphone-<version>.ipa, which AltStore signs again
#   tools/iphone.sh source        # build/iphone/altstore.json, the AltStore source for that .ipa
#   tools/iphone.sh lib sim|ios   # the Rust library alone
#   tools/iphone.sh swift sim|ios # the app alone, over the library built last
set -euo pipefail
cd "$(dirname "$0")/.."

out=build/iphone
version=$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
export NORI_VERSION="${NORI_VERSION:-$version}"
export NORI_BUILD="${NORI_BUILD:-$(git rev-list --count HEAD)}"
# What About says the app is made of, by version: "symphonia=0.6.1 rusqlite=0.40.2 …".
NORI_LIBRARIES=$(awk -F'"' '/^name = "(symphonia|rusqlite|rustfft)"$/ { name = $2; getline; printf "%s=%s ", name, $2 }' Cargo.lock)
export NORI_LIBRARIES
# Xcode's own command line, wherever xcode-select points.
if ! xcodebuild -version > /dev/null 2>&1; then export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer; fi
command -v xcodegen > /dev/null || { echo "iphone: needs XcodeGen (brew install xcodegen)" >&2; exit 1; }

# $1 sim or ios: the Rust library, where the project links it from.
lib() {
  local target sdk profile dir
  case "$1" in
    sim) target=aarch64-apple-ios-sim sdk=iphonesimulator profile=${NORI_IPHONE_PROFILE:-dev} ;;
    ios) target=aarch64-apple-ios sdk=iphoneos profile=${NORI_IPHONE_PROFILE:-dist} ;;
    *) echo "iphone: sim or ios, not $1" >&2; exit 2 ;;
  esac
  dir=$profile
  if [ "$profile" = dev ]; then dir=debug; fi
  IPHONEOS_DEPLOYMENT_TARGET=18.0 python3 tools/with-resource.py build \
    cargo build --profile "$profile" --target "$target" -p nori-ios --features neural-beats
  mkdir -p "$out/lib/$sdk"
  cp "${CARGO_TARGET_DIR:-target}/$target/$dir/libnori_ios.a" "$out/lib/$sdk/"
}

# Where Xcode leaves the app for $1.
product() {
  if [ "$1" = sim ]; then echo "$out/derived/Build/Products/Debug-iphonesimulator/nori.app"
  else echo "$out/derived/Build/Products/Release-iphoneos/nori.app"; fi
}

# $1 sim or ios: the app around it.
swift() {
  local sdk config platform log
  case "$1" in
    sim) sdk=iphonesimulator config=Debug platform='iOS Simulator' ;;
    ios) sdk=iphoneos config=Release platform=iOS ;;
    *) echo "iphone: sim or ios, not $1" >&2; exit 2 ;;
  esac
  (cd iphone && xcodegen generate --quiet)
  mkdir -p "$out"
  log="$out/xcodebuild-$1.log"
  if ! python3 tools/with-resource.py build xcodebuild -project iphone/nori.xcodeproj -scheme nori \
    -configuration "$config" -sdk "$sdk" -derivedDataPath "$out/derived" -destination "generic/platform=$platform" \
    ARCHS=arm64 ONLY_ACTIVE_ARCH=NO build > "$log" 2>&1; then
    grep -E '^/.*error:|^error:|Undefined symbols|ld: |referenced from' "$log" | sort -u | head -60 >&2
    echo "iphone: the build failed ($log)" >&2
    exit 1
  fi
  product "$1"
}

# The app as an .ipa. Its ad hoc signature carries the entitlements AltStore reads before it signs with the
# listener's own account.
ipa() {
  local stage file
  stage=$(mktemp -d "${TMPDIR:-/tmp}/nori-iphone.XXXXXX")
  file="$PWD/$out/nori-iphone-$NORI_VERSION.ipa"
  mkdir "$stage/Payload"
  cp -R "$(product ios)" "$stage/Payload/"
  codesign --force --sign - --entitlements iphone/Widgets/widgets.entitlements "$stage/Payload/nori.app/PlugIns/noriWidgets.appex"
  codesign --force --sign - --entitlements iphone/App/nori.entitlements "$stage/Payload/nori.app"
  (cd "$stage" && zip -qry nori.ipa Payload)
  mv -f "$stage/nori.ipa" "$file"
  echo "$file"
}

case "${1:-}" in
  sim) lib sim; swift sim ;;
  ipa) lib ios; swift ios; ipa ;;
  source) python3 tools/altstore.py "$out/nori-iphone-$NORI_VERSION.ipa" "$out/altstore.json" ;;
  lib | swift) "$1" "${2:-sim}" ;;
  *) sed -n '2,9s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
