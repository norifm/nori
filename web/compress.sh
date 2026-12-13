#!/usr/bin/env bash
# Fonts are compressed already. Brotli and gzip can copy the source timestamp, so check the bytes
# before reusing a compressed file. The second directory can hold an earlier build.
# Pass a path under the output directory to start compressing one module while the rest build.
set -euo pipefail
cd "$1"
find "${3:-.}" -type f ! -name '*.woff2' ! -name '*.br' ! -name '*.gz' -print0 |
  xargs -0 -r -P4 -I{} bash -ec '
    set -o pipefail
    file=$2
    previous=$1
    compress() {
      local tool=$1 ext=$2
      shift 2
      local copy=$file.$ext
      if [[ -n $previous && ! -f $copy ]]; then copy=$previous/$copy; fi
      if [[ -f $copy ]] && "$tool" -dc "$copy" | cmp -s - "$file"; then
        if [[ $copy != "$file.$ext" ]]; then mv "$copy" "$file.$ext"; fi
      else
        "$tool" "$@" -f -k "$file"
      fi
    }
    compress brotli br -q 11
    compress gzip gz -9
  ' _ "${2:-}" {}
