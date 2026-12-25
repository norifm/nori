#!/usr/bin/env bash
# Prepares a Linux worker to compile the Mac clients (build.py --compile-into): macos-cc on the PATH and a
# macOS 26 SDK, which turns on Liquid Glass window controls. Needs clang, lld and llvm.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
version=26.1
checksum=beee7212d265a6d2867d0236cc069314b38d5fb3486a6515734e76fa210c784c
archive="$RUNNER_TEMP/macos-sdk.tar.xz"
curl -fsSL --retry 3 "https://github.com/joseluisq/macosx-sdks/releases/download/$version/MacOSX$version.sdk.tar.xz" -o "$archive"
echo "$checksum  $archive" | sha256sum --check
sudo tar -xf "$archive" -C /opt
rm "$archive"
sudo ln -s "$here/macos-cc.sh" /usr/local/bin/macos-cc
sudo ln -s "$here/macos-cc.sh" /usr/local/bin/macos-cxx
echo "SDKROOT=/opt/MacOSX$version.sdk" >> "$GITHUB_ENV"
