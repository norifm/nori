#!/usr/bin/env bash
# Prepare Apple cross-compilation tools on Linux without building Dockerfile.macos.
# Installs into $NORI_APPLE_DIR (default /opt/nori-apple) so CI can cache the directory.
#
#   tools/host-release/apple-tools.sh macos
#   tools/host-release/apple-tools.sh iphone
set -euo pipefail

kind="${1:-}"
dir="${NORI_APPLE_DIR:-/opt/nori-apple}"
sdk_dir="${NORI_APPLE_SDK_DIR:-$dir}"
here="$(cd "$(dirname "$0")" && pwd)"
arch="$(uname -m)"

mkdir -p "$dir/bin" "$sdk_dir"

fetch() {
  local url="$1" dest="$2" digest="$3" tmp="${2}.tmp.$$"
  rm -f "$tmp"
  curl -sSfL --connect-timeout 20 --max-time 180 --retry 4 --retry-delay 3 --retry-all-errors "$url" -o "$tmp"
  if ! echo "$digest  $tmp" | sha256sum -c -; then
    rm -f "$tmp"
    return 1
  fi
  mv "$tmp" "$dest"
}

install_rcodesign() {
  if [ -x "$dir/bin/rcodesign" ]; then return; fi
  case "$arch" in
    aarch64) digest=4af92c87ddf52f5f2d1258a3b4e56c7dcb8f1b2468df744976c5f139e031961f ;;
    x86_64) digest=dbe85cedd8ee4217b64e9a0e4c2aef92ab8bcaaa41f20bde99781ff02e600002 ;;
    *) echo "unsupported arch: $arch" >&2; exit 1 ;;
  esac
  tmp="$(mktemp)"
  fetch "https://github.com/indygreg/apple-platform-rs/releases/download/apple-codesign/0.29.0/apple-codesign-0.29.0-$arch-unknown-linux-musl.tar.gz" "$tmp" "$digest"
  tar -xzf "$tmp" -C "$dir/bin" --strip-components 1 --wildcards '*/rcodesign'
  rm -f "$tmp"
}

install_libdmg() {
  if [ -x "$dir/bin/dmg" ] && [ -x "$dir/bin/hfsplus" ]; then return; fi
  tmp="$(mktemp -d)"
  fetch "https://github.com/planetbeing/libdmg-hfsplus/archive/7ac55ec64c96f7800d9818ce64c79670e7f02b67.tar.gz" \
    "$tmp/libdmg.tar.gz" "56fbdc48ec110966342f0ecddd6f8f89202f4143ed2a3336e42bbf88f940850c"
  tar -xzf "$tmp/libdmg.tar.gz" -C "$tmp"
  src="$tmp/libdmg-hfsplus-7ac55ec64c96f7800d9818ce64c79670e7f02b67"
  # dmg/CMakeLists.txt uses INCLUDE(FindOpenSSL), which ignores CMAKE_DISABLE_FIND_PACKAGE_OpenSSL
  # and breaks against OpenSSL 3 headers on GitHub's Ubuntu runners.
  sed -i '/INCLUDE(FindOpenSSL)/d' "$src/dmg/CMakeLists.txt"
  cmake -S "$src" -B "$tmp/build" -DCMAKE_INSTALL_PREFIX="$dir" >/dev/null
  cmake --build "$tmp/build" -j"$(nproc)" >/dev/null
  cmake --install "$tmp/build" >/dev/null
  rm -rf "$tmp"
}

install_macos_sdk() {
  if [ -d "$sdk_dir/MacOSX26.1.sdk" ]; then return; fi
  archive="$dir/MacOSX26.1.sdk.tar.xz"
  if [ ! -f "$archive" ]; then
    fetch "https://github.com/joseluisq/macosx-sdks/releases/download/26.1/MacOSX26.1.sdk.tar.xz" \
      "$archive" "beee7212d265a6d2867d0236cc069314b38d5fb3486a6515734e76fa210c784c"
  fi
  tar -xJf "$archive" -C "$sdk_dir"
}

install_iphone_sdk() {
  if [ -d "$sdk_dir/iPhoneOS26.5.sdk" ]; then return; fi
  archive="$dir/iPhoneOS26.5.sdk.zip"
  if [ ! -f "$archive" ]; then
    fetch "https://github.com/xybp888/iOS-SDKs/releases/download/iOS26.5-SDKs/iPhoneOS26.5.sdk.zip" \
      "$archive" "bed0f155d84e98ad8273b3bd57a0816ae5e772e1aa8539e6d79476221ce33173"
  fi
  unzip -q "$archive" 'iPhoneOS26.5.sdk/*' \
    -x 'iPhoneOS26.5.sdk/System/Library/PrivateFrameworks/*' 'iPhoneOS26.5.sdk/usr/lib/system/*' -d "$sdk_dir"
}

case "$kind" in
  macos)
    install_macos_sdk
    install_rcodesign
    install_libdmg
    cp "$here/macos-cc.sh" "$dir/bin/macos-cc"
    chmod +x "$dir/bin/macos-cc"
    ln -sf macos-cc "$dir/bin/macos-cxx"
    ;;
  macos-sdk)
    install_macos_sdk
    install_rcodesign
    ;;
  iphone)
    install_iphone_sdk
    install_rcodesign
    cp "$here/iphone-cc.sh" "$dir/bin/iphone-cc"
    chmod +x "$dir/bin/iphone-cc"
    ;;
  *)
    echo "usage: $0 macos|macos-sdk|iphone" >&2
    exit 2
    ;;
esac

if [ -x /usr/bin/ld64.lld-20 ]; then
  ln -sf /usr/bin/ld64.lld-20 "$dir/bin/ld64.lld"
fi
if [ -x /usr/bin/llvm-ar-20 ] && ! command -v llvm-ar >/dev/null 2>&1; then
  ln -sf /usr/bin/llvm-ar-20 "$dir/bin/llvm-ar"
fi
