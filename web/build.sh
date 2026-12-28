#!/usr/bin/env bash
# The web client into web/dist: core.wasm (nori-web without the engine: sign-in and the library),
# player.wasm (with it: the shared session and the engine, loaded on the first Play, decoding with the
# browser's WebCodecs), codecs.wasm (crates/web-codecs: Vorbis, ALAC and Opus decoded in Rust, loaded with
# the player), rhythm.wasm (Nori's rhythm model, fetched when AutoMix first needs it) and letters.wasm (the
# words of lyrics nobody timed, fetched with the first of them), each with its wasm-bindgen glue and run
# through wasm-opt -Oz; then the shell (Svelte 5, type-checked with svelte-check and built with Vite;
# web/package.json pins them). Prints each piece's raw and brotli size, the first paint's and the full
# load's. Every file gets .br and .gz twins for the server to send.
# Needs: the wasm32-unknown-unknown target, wasm-bindgen-cli matching Cargo.lock, wasm-opt (binaryen),
# brotli, python3, node 22.12 or later with npm, and a clang that targets wasm32 for SQLite's C
# (tools/wasm-clang.sh finds one).
# `web/build.sh --shell` builds the shell again over the modules already in web/dist/pkg.
# `web/build.sh --check` skips release LTO and precompression, and runs wasm-opt at -O0.
# NORI_WEB_SIDE_BY_SIDE=1 compiles the modules at the same time, each in a target of its own (CI): most of a
# module's build waits for one core. It skips the queue for builds, so it is for a machine with nothing else to do.
set -euo pipefail
shell_only=false
check_only=false
case "${1:-}" in
  --shell) shell_only=true ;;
  --check) check_only=true ;;
  "") ;;
  *) echo "usage: web/build.sh [--shell|--check]" >&2; exit 2 ;;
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
if $shell_only && { [ ! -f "$dist/pkg/player.wasm" ] || [ ! -f "$dist/pkg/rhythm.wasm" ] || [ ! -f "$dist/pkg/letters.wasm" ]; }; then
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
cp "$root/crates/beat-model/solo.weights" "$dist/pkg/"

# Vector instructions: a browser that lets nori open its databases' files has them, both are from March 2023 or before.
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-C target-feature=+simd128"

side_by_side=false
if [[ ${NORI_WEB_SIDE_BY_SIDE:-} == 1 ]]; then side_by_side=true; fi
queue=(python3 "$root/tools/with-resource.py" build)
if $side_by_side; then queue=(env); fi

# One module: `name` built from `package` with cargo's `flags`.
module() {
  local name="$1" package="$2" target="$root/target"; shift 2
  if $side_by_side; then target+="/web-$name"; fi
  "${queue[@]}" cargo build --profile web --target wasm32-unknown-unknown --target-dir "$target" -p "$package" "$@"
  bind_copy "$name" "$target/wasm32-unknown-unknown/web/${package//-/_}.wasm"
}

# Nori's rhythm model, and letters.wasm, which places the words of lyrics nobody timed: built for speed, in a target
# of their own as that changes every crate they link.
rhythm() {
  local fast=3
  if $check_only; then fast=0; fi
  CARGO_PROFILE_WEB_OPT_LEVEL=$fast \
    "${queue[@]}" cargo build --profile web --target wasm32-unknown-unknown --target-dir "$root/target/web-rhythm" -p nori-web-rhythm -p nori-web-letters
  bind_copy rhythm "$root/target/web-rhythm/wasm32-unknown-unknown/web/nori_web_rhythm.wasm"
  bind_copy letters "$root/target/web-rhythm/wasm32-unknown-unknown/web/nori_web_letters.wasm"
}

# Telling a singer from the band for a mix is nine tenths of all the engine does then: nori-player is built for speed.
# That is 10 kB more to download.
fast="profile.web.package.nori-player.opt-level=2"
if $check_only; then fast="profile.web.package.nori-player.opt-level=0"; fi

bind_copy() {
  local name="$1" wasm="$2"
  # Cargo overwrites the player with the core. Bind a copy while it compiles.
  cp "$wasm" "$dist/pkg/$name.wasm"
  bind_module "$name" "$dist/pkg/$name.wasm" &
  jobs+=("$!")
}

# Builds one of the modules while the script goes on.
beside() {
  (
    jobs=()
    "$@"
    for job in "${jobs[@]}"; do wait "$job"; done
  ) &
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

if $shell_only; then
  prepare_shell
  typecheck &
  checker=$!
  build_shell
else
  # Vite leaves dist/pkg intact. Type-check after all four declarations are ready.
  (
    prepare_shell
    build_shell
    if ! $check_only; then "$here/compress.sh" "$dist" "$previous" ./assets; fi
  ) &
  jobs=("$!")
  run=
  if $side_by_side; then run=beside; fi
  # Let the largest module optimize and compress while Cargo builds the smaller ones.
  $run module player nori-web --config "$fast"
  $run module core nori-web --no-default-features
  $run module codecs nori-web-codecs
  $run rhythm
  for job in "${jobs[@]}"; do wait "$job"; done
  typecheck &
  checker=$!
fi

# The service worker keeps this build's shell and modules, under the hash of them all.
# Not the compressed twins, nor the plugin host's generator and worker, fetched only with a plugin,
# nor the fonts past Latin, kept once a page needs them.
kept=$(cd "$dist" && ls index.html decoder.js $(ls assets/* | grep -Ev '\.(br|gz)$|js-component-bindgen|/(install|runner|hls)-|-rest-') pkg/core.js pkg/core.wasm pkg/player.js pkg/player.wasm pkg/codecs.js pkg/codecs.wasm)
build=$(cd "$dist" && cat $kept pkg/rhythm.js pkg/rhythm.wasm pkg/letters.js pkg/letters.wasm pkg/solo.weights | python3 -c 'import hashlib, sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest()[:16])')
files=$(printf '%s\n' $kept | python3 -c 'import json,sys; print(json.dumps(sys.stdin.read().split()))')
sed -i.bak -e "s|__BUILD__|$build|" -e "s|__FILES__|$files|" "$dist/sw.js" && rm "$dist/sw.js.bak"
if ! $check_only; then "$here/compress.sh" "$dist" "$previous"; fi
wait "$checker"
echo "build $build"
if ! $check_only; then
  python3 "$here/sizes.py" "$dist" "$files"
fi
