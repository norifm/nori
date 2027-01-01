#!/usr/bin/env bash
# Rust repeats metadata in libraries and links the same code into many test binaries.
# Use a 2 GiB window to match those copies. PAX preserves Cargo's subsecond timestamps.
set -euo pipefail
archive="$RUNNER_TEMP/nori-target.tar.zst"
case "$1" in
  save)
    # Keep each .rlib beside its .rmeta even when the runner lists files in hash order.
    options=(--format=pax)
    if [[ $(tar --version) == *"GNU tar"* ]]; then
      # Cargo needs the full mtime. The sweep resets access times after restore.
      options+=(--sort=name --pax-option=delete=atime,delete=ctime)
    fi
    # Spend a few seconds on the writer. Each archive is restored by many builds,
    # and a new archive has to fit beside the one it will replace.
    tar "${options[@]}" --exclude=target/plugin-fixture/out --exclude=target/test-fixtures/ffmpeg \
      --exclude=target/doc --exclude=target/nextest --exclude=target/cargo-timings --exclude=target/tmp -cf - target |
      zstd -q -7 -T4 --long=31 -o "$archive"
    ;;
  restore)
    if [[ -f "$archive" ]]; then
      zstd -q -dc --long=31 "$archive" | tar -xf -
      rm "$archive"
    fi
    ;;
  *) exit 2 ;;
esac
