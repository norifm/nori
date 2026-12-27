#!/usr/bin/env bash
# The desktop verifies this exact sha256sum line, including the version in the filename.
set -euo pipefail
cd "$1"
installers=(nori-desktop-*-windows-x86_64-setup.exe)
[[ ${#installers[@]} == 1 && -f ${installers[0]} ]]
setup=${installers[0]}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '%s\n' "$NORI_WINDOWS_UPDATE_PRIVATE_KEY" > "$work/key.pem"
unset NORI_WINDOWS_UPDATE_PRIVATE_KEY
key=$(openssl pkey -in "$work/key.pem" -pubout -outform DER | od -An -v -tx1 | tr -d ' \n')
if [[ "$key" != "302a300506032b6570032100$NORI_WINDOWS_UPDATE_PUBLIC_KEY" ]]; then
    echo "Windows update signing key does not match the desktop public key" >&2
    exit 1
fi
sha256sum "$setup" > "$work/manifest"
openssl pkeyutl -sign -inkey "$work/key.pem" -rawin -in "$work/manifest" -out "$setup.sig"
