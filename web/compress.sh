#!/usr/bin/env bash
# Every file under $1 beside its brotli and gzip twins, for a server to send as they are; a twin newer
# than its file is kept. Fonts are compressed already. Fails when either compressor fails on any file.
set -euo pipefail
find "$1" -type f ! -name '*.woff2' ! -name '*.br' ! -name '*.gz' -print0 |
  xargs -0 -r -P4 -I{} sh -ec 'f="$1"; [ "$f.br" -nt "$f" ] || brotli -q 11 -f -k "$f"; [ "$f.gz" -nt "$f" ] || gzip -9 -f -k "$f"' _ {}
