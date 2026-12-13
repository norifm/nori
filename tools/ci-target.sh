#!/usr/bin/env bash
# Rust repeats metadata in libraries and links the same code into many test binaries.
# Use a 2 GiB window to match those copies. PAX preserves Cargo's subsecond timestamps.
set -euo pipefail
archive="$RUNNER_TEMP/nori-target.tar.zst"
case "$1" in
  save)
    # Keep each .rlib beside its .rmeta even when the runner lists files in hash order.
    order=
    if [[ $(tar --version) == *"GNU tar"* ]]; then order=--sort=name; fi
    tar ${order:+"$order"} --format=pax --exclude=target/plugin-fixture/out --exclude=target/test-fixtures/ffmpeg -cf - target |
      zstd -q -T4 --long=31 -o "$archive"
    ;;
  restore)
    if [[ -f "$archive" ]]; then
      zstd -q -dc --long=31 "$archive" | tar -xf -
      rm "$archive"
    fi
    ;;
  *) exit 2 ;;
esac
