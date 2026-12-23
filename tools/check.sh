#!/usr/bin/env bash
# One heavy host check at a time across worktrees; test selection stays Cargo's.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/.."
case "${1:-}" in
  rust) shift; exec python3 "$here/with-resource.py" build cargo nextest run --test-threads 4 "$@" ;;
  changed) exec python3 "$here/with-resource.py" build python3 "$here/check-changed.py" ;;
  clippy) shift; exec python3 "$here/with-resource.py" build cargo clippy --all-targets "$@" -- -D warnings ;;
  rust-doc) shift; exec python3 "$here/with-resource.py" build cargo test --doc "$@" ;;
  web)
    # CI's wasm clippy, both modules and the rhythm model's, with web/build.sh's clang for the wasm C parts.
    . "$here/wasm-clang.sh"
    wasm_clang || exit 1
    for f in "" --no-default-features; do
      python3 "$here/with-resource.py" build cargo clippy --target wasm32-unknown-unknown -p nori-web --all-targets $f -- -D warnings
    done
    python3 "$here/with-resource.py" build cargo clippy --target wasm32-unknown-unknown -p nori-web-rhythm -- -D warnings ;;
  # The iPod's host, without the desktop parts a workspace build turns on.
  ipod) exec python3 "$here/with-resource.py" build cargo clippy -p nori-ios --all-targets -- -D warnings ;;
  android) shift; exec python3 "$here/with-resource.py" build ./gradlew :app:assembleDebug "$@" ;;
  bazel) shift; exec python3 "$here/with-resource.py" build bazel "$@" ;;
  *) echo "usage: check.sh changed|rust [--workspace|-p CRATE ...]|clippy [--workspace|-p CRATE ...]|rust-doc [...]|web|ipod|android [GRADLE OPTIONS]|bazel COMMAND [...]" >&2; exit 2 ;;
esac
