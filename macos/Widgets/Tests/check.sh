#!/usr/bin/env bash
# Tests the widgets' links, then builds and verifies the widgets for both kinds of Mac. Runs on a Mac with Xcode
# or in the Linux image of tools/host-release/Dockerfile.macos.
set -euo pipefail
cd "$(dirname "$0")/../../.."
work=$(mktemp -d "${TMPDIR:-/tmp}/nori-widgets.XXXXXX")
trap 'rm -rf "$work"' EXIT
if [ "$(uname)" = Darwin ]; then
  xcrun swiftc macos/Widgets/{Bridge/WidgetBridge,Sources/WidgetCommand,Tests/WidgetLinks}.swift -o "$work/links"
  "$work/links"
  xcrun swiftc macos/Widgets/{Sources/WidgetKinds,Tests/WidgetProgress}.swift -o "$work/progress"
  "$work/progress"
else
  # The test runs here, so for Linux, where CryptoKit's code is the package swift-crypto.
  mkdir -p "$work/links/Sources/links"
  cp macos/Widgets/{Sources/WidgetCommand,Tests/WidgetLinks}.swift "$work/links/Sources/links/"
  cat > "$work/links/Package.swift" <<'SWIFT'
// swift-tools-version:6.0
import PackageDescription
let package = Package(name: "links", dependencies: [.package(url: "https://github.com/apple/swift-crypto.git", exact: "3.15.1")],
                      targets: [.executableTarget(name: "links", dependencies: [.product(name: "Crypto", package: "swift-crypto")],
                                                  swiftSettings: [.swiftLanguageMode(.v5)])])
SWIFT
  env -u SDKROOT swift run --package-path "$work/links"
fi
builds=()
for arch in arm64 x86_64; do
  python3 macos/Widgets/build.py --output "$work/$arch" --version 1.3.5 --arch "$arch" &
  builds+=($!)
done
# Let both compilers finish before cleaning up their shared directory, even if one fails.
result=0
for build in "${builds[@]}"; do wait "$build" || result=$?; done
if [ "$result" -ne 0 ]; then exit "$result"; fi
for arch in arm64 x86_64; do python3 macos/Widgets/Tests/check.py "$work/$arch" "$arch"; done
