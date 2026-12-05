#!/bin/sh
# Slint's preview MCP server (slint-ui/ai-plugins): checks a .slint file and renders its first frame,
# headless. Fetched once per pinned commit into the cache; stdout stays the MCP channel, so git is quiet.
set -eu
commit=c2991ef3275c01ff92e74e44fecd623ec6aca621
dir="${XDG_CACHE_HOME:-$HOME/.cache}/nori/slint-ai-plugins-$commit"
if [ ! -f "$dir/mcp/slint-preview/server.mjs" ]; then
  mkdir -p "$(dirname "$dir")"
  fetched=$(mktemp -d "$dir.XXXXXX")
  git -C "$fetched" init -q
  git -C "$fetched" fetch -q --depth 1 https://github.com/slint-ui/ai-plugins "$commit" >&2
  git -C "$fetched" checkout -q FETCH_HEAD
  if [ -e "$dir" ]; then rm -rf "$fetched"; else mv "$fetched" "$dir"; fi
fi
exec node "$dir/mcp/slint-preview/server.mjs" --headless
