#!/usr/bin/env bash
# The web client into web/dist: core.wasm (nori-web without the engine: sign-in and the library),
# player.wasm (with it: the shared session and the engine, loaded on the first Play, decoding with the
# browser's WebCodecs) and player-codecs.wasm (the same with Vorbis, ALAC and Opus decoded in Rust, for a
# browser without them), and rhythm.wasm (Nori's rhythm model, fetched when AutoMix first needs it), each
# with its wasm-bindgen glue and run through wasm-opt -Oz; then the shell (Svelte 5, type-checked with
# svelte-check and built with Vite; web/package.json pins them). Prints each piece's raw and brotli
# size, the first paint's and the full load's. Every file gets .br and .gz twins for the server to send.
# Needs: the wasm32-unknown-unknown target, wasm-bindgen-cli matching Cargo.lock, wasm-opt (binaryen),
# brotli, python3, node 22.12 or later with npm, and a clang that targets wasm32 for SQLite's C
# (tools/wasm-clang.sh finds one).
# `web/build.sh --shell` builds the shell again over the modules already in web/dist/pkg.
# `web/build.sh --module NAME` builds only that module, for CI to build each on its own runner before --shell.
# `web/build.sh --check` skips release LTO and precompression, and runs wasm-opt at -O0.
set -euo pipefail
shell_only=false
check_only=false
only=
case "${1:-}" in
  --shell) shell_only=true ;;
  --check) check_only=true ;;
  --module) only="${2:?usage: web/build.sh --module player-codecs|player|core|rhythm}" ;;
  "") ;;
  *) echo "usage: web/build.sh [--shell|--check|--module NAME]" >&2; exit 2 ;;
esac
here="$(cd "$(dirname "$0")" && pwd)"
root="$here/.."
dist="$here/dist"

. "$root/tools/wasm-clang.sh"
$shell_only || wasm_clang || exit 1

# SQLite as the core uses it (FTS5, JSON): sqlite-wasm-rs's extras it never asks for left out (R-tree,
# sessions, the introspection tables, UTF-16, column metadata), and its C optimized for size.
export CFLAGS_wasm32_unknown_unknown="${CFLAGS_wasm32_unknown_unknown:-} -USQLITE_ENABLE_RTREE -USQLITE_ENABLE_SESSION \
  -USQLITE_ENABLE_PREUPDATE_HOOK -USQLITE_ENABLE_BYTECODE_VTAB -USQLITE_ENABLE_DBPAGE_VTAB -USQLITE_ENABLE_DBSTAT_VTAB \
  -USQLITE_ENABLE_STMTVTAB -USQLITE_ENABLE_COLUMN_METADATA -USQLITE_ENABLE_UNKNOWN_SQL_FUNCTION -USQLITE_ENABLE_OFFSET_SQL_FUNC \
  -USQLITE_ENABLE_MATH_FUNCTIONS -USQLITE_ENABLE_API_ARMOR -USQLITE_ENABLE_UNLOCK_NOTIFY -DSQLITE_OMIT_PROGRESS_CALLBACK \
  -DSQLITE_OMIT_COMPLETE -DSQLITE_OMIT_GET_TABLE -DSQLITE_OMIT_TCL_VARIABLE -DSQLITE_OMIT_UTF16 -DSQLITE_DQS=0 \
  -DSQLITE_DEFAULT_MEMSTATUS=0 -DSQLITE_MAX_EXPR_DEPTH=0 -Oz"

previous=
if $shell_only && { [ ! -f "$dist/pkg/player.wasm" ] || [ ! -f "$dist/pkg/rhythm.wasm" ]; }; then
  echo "no modules in $dist/pkg: build them first (web/build.sh)" >&2
  exit 1
fi
trap 'wait; if [[ -n $previous ]]; then rm -rf "$previous"; fi' EXIT
if ! $check_only && [ -d "$dist" ]; then
  previous=$(mktemp -d)
  if [ -d "$dist/assets" ]; then mv "$dist/assets" "$previous/"; fi
  if ! $shell_only && [ -d "$dist/pkg" ]; then mv "$dist/pkg" "$previous/"; fi
fi
if $shell_only; then
  find "$dist" -mindepth 1 -maxdepth 1 ! -name pkg -exec rm -rf {} +
else
  rm -rf "$dist"
fi
mkdir -p "$dist/pkg" "$here/src/pkg"
# The network that takes a singer out of a song: fetched by the player for the first mix that would go by it.
if [ -z "$only" ]; then cp "$root/crates/beat-model/solo.weights" "$dist/pkg/"; fi

# One module: `name` built with cargo's `flags`. An old browser without vector instructions can run it.
module() {
  local name="$1"; shift
  python3 "$root/tools/with-resource.py" build cargo build --profile web --target wasm32-unknown-unknown -p nori-web "$@"
  bind_copy "$name" "$root/target/wasm32-unknown-unknown/web/nori_web.wasm"
}

# Nori's rhythm model (rhythm.wasm): built for speed, with the browser's vector instructions, in a target of its own
# as they change every crate it links.
rhythm() {
  local fast=3
  if $check_only; then fast=0; fi
  CARGO_PROFILE_WEB_OPT_LEVEL=$fast CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-C target-feature=+simd128" \
    python3 "$root/tools/with-resource.py" build cargo build --profile web --target wasm32-unknown-unknown --target-dir "$root/target/web-rhythm" -p nori-web-rhythm
  bind_copy rhythm "$root/target/web-rhythm/wasm32-unknown-unknown/web/nori_web_rhythm.wasm"
}

# Telling a singer from the band in a mix is nine tenths of all the engine does then: nori-player is built for speed.
# That is 10 kB more to download.
fast="profile.web.package.nori-player.opt-level=2"
if $check_only; then fast="profile.web.package.nori-player.opt-level=0"; fi

# The engine for browsers with decoders of their own (player.wasm), with the vector instructions every one of them has:
# three times faster at that. In a target of its own, like the rhythm model.
player() {
  CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-C target-feature=+simd128" \
    python3 "$root/tools/with-resource.py" build cargo build --profile web --target wasm32-unknown-unknown --target-dir "$root/target/web-player" -p nori-web --config "$fast"
  bind_copy player "$root/target/web-player/wasm32-unknown-unknown/web/nori_web.wasm"
}

bind_copy() {
  local name="$1" wasm="$2"
  # Cargo overwrites nori_web.wasm on the next build. Bind a copy while it compiles.
  cp "$wasm" "$dist/pkg/$name.wasm"
  bind_module "$name" "$dist/pkg/$name.wasm" &
  jobs+=("$!")
}

bind_module() {
  local name="$1"
  wasm-bindgen --target web --out-dir "$dist/pkg" --out-name "$name" "$2"
  mv "$dist/pkg/$name.d.ts" "$here/src/pkg/$name.d.ts"
  rm -f "$dist/pkg/${name}_bg.wasm.d.ts"
  # The check runs the shipping wasm-opt command at -O0, so a broken invocation fails here too.
  local level=-Oz
  if $check_only; then level=-O0; fi
  python3 "$here/optimize.py" "$name" "$level" "$previous"
  rm "$dist/pkg/${name}_bg.wasm"
  sed -i.bak "s/${name}_bg\.wasm/$name.wasm/g" "$dist/pkg/$name.js"
  rm "$dist/pkg/$name.js.bak"
  if ! $check_only; then "$here/compress.sh" "$dist" "$previous" "./pkg/$name.wasm"; fi
}

typecheck() (
  cd "$here"
  # The Svelte transform cache uses timestamps and file sizes. Keep only the TypeScript cache.
  rm -rf .svelte-check/svelte .svelte-check/manifest.json
  ./node_modules/.bin/svelte-check --tsconfig ./tsconfig.json --fail-on-warnings --output human --incremental
)

prepare_shell() (
  cd "$here"
  [ node_modules/.package-lock.json -nt package-lock.json ] || npm ci --no-audit --no-fund
  # Inter and Literata are the Android app's files, cut into WOFF2 for the shell to bundle (not kept in git here).
  node fonts.mjs --reuse
)

build_shell() (
  cd "$here"
  # The decoder writes only decoder.js. Both Vite builds keep the other files in dist.
  trap 'wait' EXIT
  ./node_modules/.bin/vite build --mode decoder --logLevel warn &
  decoder=$!
  ./node_modules/.bin/vite build --logLevel warn
  wait "$decoder"
)

if $check_only; then
  export CARGO_PROFILE_WEB_LTO="${CARGO_PROFILE_WEB_LTO:-off}"
  export CARGO_PROFILE_WEB_OPT_LEVEL="${CARGO_PROFILE_WEB_OPT_LEVEL:-0}"
  export CARGO_PROFILE_WEB_CODEGEN_UNITS="${CARGO_PROFILE_WEB_CODEGEN_UNITS:-16}"
fi

# One of the four modules, by name.
build_module() {
  case "$1" in
    player-codecs) module player-codecs --features rust-codecs --config "$fast" ;;
    player) player ;;
    core) module core --no-default-features ;;
    rhythm) rhythm ;;
    *) echo "no web module $1" >&2; return 2 ;;
  esac
}

if [ -n "$only" ]; then
  jobs=()
  build_module "$only"
  wait "${jobs[@]}"
  exit
fi

if $shell_only; then
  prepare_shell
  typecheck &
  checker=$!
  build_shell
else
  # Vite leaves dist/pkg intact. Type-check after all four declarations are ready.
  (prepare_shell; build_shell) &
  jobs=("$!")
  # Let the largest module optimize and compress while Cargo builds the smaller ones.
  build_module player-codecs
  build_module player
  build_module core
  build_module rhythm
  for job in "${jobs[@]}"; do wait "$job"; done
  typecheck &
  checker=$!
fi

# The service worker keeps this build's shell and modules (the Rust-codecs player once fetched), under
# the hash of them all.
# Not the plugin host's generator and worker, fetched only with a plugin, nor the fonts past Latin,
# kept once a page needs them.
kept=$(cd "$dist" && ls index.html decoder.js $(ls assets/* | grep -Ev 'js-component-bindgen|/(install|runner|hls)-|-rest-') pkg/core.js pkg/core.wasm pkg/player.js pkg/player.wasm pkg/player-codecs.js)
build=$(cd "$dist" && cat $kept pkg/player-codecs.wasm pkg/rhythm.js pkg/rhythm.wasm pkg/solo.weights | python3 -c 'import hashlib, sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest()[:16])')
files=$(printf '%s\n' $kept | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read().split()))')
sed -i.bak -e "s|__BUILD__|$build|" -e "s|__FILES__|$files|" "$dist/sw.js" && rm "$dist/sw.js.bak"
if ! $check_only; then "$here/compress.sh" "$dist" "$previous"; fi
wait "$checker"
echo "build $build"
if ! $check_only; then
  python3 "$here/sizes.py" "$dist" "$files"
fi
