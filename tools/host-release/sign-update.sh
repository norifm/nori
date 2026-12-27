#!/usr/bin/env bash
# The desktop verifies this exact sha256sum line, including the version in the filename.
set -euo pipefail
cd "$1"
packages=(nori-desktop-*-windows-x86_64-setup.exe nori-desktop-*-macos-{aarch64,x86_64}.dmg nori-desktop-*-linux-{aarch64,x86_64}.AppImage)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '%s\n' "$NORI_DESKTOP_UPDATE_PRIVATE_KEY" > "$work/key.pem"
unset NORI_DESKTOP_UPDATE_PRIVATE_KEY
key=$(openssl pkey -in "$work/key.pem" -pubout -outform DER | od -An -v -tx1 | tr -d ' \n')
if [[ "$key" != "302a300506032b6570032100$NORI_DESKTOP_UPDATE_PUBLIC_KEY" ]]; then
    echo "Desktop update signing key does not match the desktop public key" >&2
    exit 1
fi
for package in "${packages[@]}"; do
    [[ -f "$package" ]] || { echo "Missing desktop package: $package" >&2; exit 1; }
    sha256sum "$package" > "$work/manifest"
    openssl pkeyutl -sign -inkey "$work/key.pem" -rawin -in "$work/manifest" -out "$package.sig"
done
