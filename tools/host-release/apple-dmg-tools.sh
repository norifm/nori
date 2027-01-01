#!/usr/bin/env bash
# Build the dmg and hfsplus programs from the pinned libdmg-hfsplus source, which apple-tools.sh and
# Dockerfile.macos download and check. The system's C compiler and zlib are all they need: upstream's CMake files
# also build hdutil, and the encrypted images that need OpenSSL 1. Without HAVE_CRYPT that code is left out.
#
#   tools/host-release/apple-dmg-tools.sh SOURCE BIN_DIR
set -euo pipefail

src="$1"
bin="$2"
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT

compile() {
  local name="$1" file
  shift
  local files=()
  for file in "$@"; do files+=("$src/$file.c"); done
  "${CC:-cc}" -w -I"$src/includes" -o "$out/$name" "${files[@]}" -lz
}

volume=(common/abstractfile hfs/{btree,catalog,extents,fastunicodecompare,rawfile,utility,volume,xattr})
compile hfsplus "${volume[@]}" hfs/{hfs,hfslib,flatfile,hfscompress}
compile dmg "${volume[@]}" dmg/{dmg,dmglib,adc,base64,checksum,filevault,io,partition,resources,udif}
mkdir -p "$bin"
install -m 755 "$out/hfsplus" "$out/dmg" "$bin/"
