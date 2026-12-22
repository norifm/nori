#!/bin/sh
# Stage only the static browser build. Cloudflare negotiates compression.
set -eu
cd "$(dirname "$0")"
if ! test -s ../dist/pkg/player.wasm || ! test -s ../dist/pkg/core.wasm || ! test -s ../dist/pkg/player-codecs.wasm \
  || ! test -s ../dist/sw.js || grep -q __BUILD__ ../dist/sw.js; then
  echo "Run web/build.sh first" >&2
  exit 1
fi
site=.wrangler/site
mkdir -p "$site"
rsync -a --delete --exclude='*.gz' --exclude='*.br' ../dist/ "$site/"
# Static Assets serves /jam from jam.html and /share from share.html without changing the address or
# the fragment.
cp "$site/index.html" "$site/jam.html"
cp "$site/index.html" "$site/share.html"
cp _headers "$site/"
cp -R .well-known "$site/"
