#!/usr/bin/env bash
# The support folder ($1) for Linux Swift to compile for Apple's systems (swiftc -resource-dir). Its own holds
# Linux's dispatch and os headers, which would hide the SDK's.
set -euo pipefail
own=$(dirname "$(dirname "$(readlink -f "$(command -v swiftc)")")")/lib/swift
# swiftc adds -L<resource-dir>/macosx when linking widgets. The SDK supplies the libraries.
mkdir -p "$1/macosx"
for part in shims apinotes host; do ln -s "$own/$part" "$1/$part"; done
ln -s "$(readlink -f "$own/clang")" "$1/clang"
# For Apple's systems clang only finds modules named in the folder itself, not those in its subfolders.
sed -n 's|^module \([A-Za-z_]*\).*|extern module \1 "shims/module.modulemap"|p' "$own/shims/module.modulemap" > "$1/module.modulemap"
