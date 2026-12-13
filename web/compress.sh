#!/usr/bin/env bash
# Fonts are compressed already. Brotli and gzip can copy the source timestamp, so check the bytes
# before reusing a compressed file. The optional second directory holds the previous shell.
set -euo pipefail
cd "$1"
find . -type f ! -name '*.woff2' ! -name '*.br' ! -name '*.gz' -print0 |
  xargs -0 -r -P4 -I{} bash -ec '
    set -o pipefail
    file=$2
    old=$file
    if [[ -n $1 && $file == ./assets/* ]]; then old=$1/$file; fi
    compress() {
      local tool=$1 ext=$2
      shift 2
      if [[ -f "$old.$ext" ]] && "$tool" -dc "$old.$ext" | cmp -s - "$file"; then
        if [[ $file != "$old" ]]; then mv "$old.$ext" "$file.$ext"; fi
      else
        "$tool" "$@" -f -k "$file"
      fi
    }
    compress brotli br -q 11
    compress gzip gz -9
  ' _ "${2:-}" {}
