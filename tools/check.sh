#!/usr/bin/env bash
# One heavy host check at a time across worktrees; test selection stays Cargo's.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/.."
# With a nightly Cargo, every crate selection gets the workspace's features, as in CI. Otherwise `-p nori-core`
# and `-p nori-host` resolve different features and rebuild each other's dependencies. Web, iPhone and release
# builds keep their own features.
workspace_features() {
  case "$(cargo --version)" in
    *-nightly*) export CARGO_UNSTABLE_FEATURE_UNIFICATION=true CARGO_RESOLVER_FEATURE_UNIFICATION=workspace ;;
  esac
}
case "${1:-}" in
  rust) shift; workspace_features; exec python3 "$here/with-resource.py" build cargo nextest run "$@" ;;
  # Joins the queue itself, when something is left to check.
  changed) workspace_features; exec python3 "$here/check-changed.py" ;;
  clippy) shift; workspace_features; exec python3 "$here/with-resource.py" build cargo clippy --all-targets "$@" -- -D warnings ;;
  rust-doc)
    shift
    workspace_features
    # Cargo --doc requests even the cdylib and staticlib targets, which rustdoc cannot test.
    for arg in "$@"; do
      case "$arg" in
        --workspace|--all) set -- --exclude nori-android --exclude nori-ios "$@"; break ;;
        --) break ;;
      esac
    done
    exec python3 "$here/with-resource.py" build cargo test --doc "$@" ;;
  web)
    # CI's wasm clippy, every module, with web/build.sh's clang for the wasm C parts.
    . "$here/wasm-clang.sh"
    wasm_clang || exit 1
    # All in one turn: between two, other worktrees' builds would go first.
    exec python3 "$here/with-resource.py" build bash -c '
      for f in "nori-web" "nori-web --no-default-features" nori-web-codecs; do
        cargo clippy --target wasm32-unknown-unknown --all-targets -p $f -- -D warnings || exit
      done
      exec cargo clippy --target wasm32-unknown-unknown -p nori-web-rhythm -p nori-web-letters -- -D warnings' ;;
  # The iPhone's host, without the desktop parts a workspace build turns on.
  iphone) exec python3 "$here/with-resource.py" build cargo clippy -p nori-ios --all-targets -- -D warnings ;;
  android) shift; exec python3 "$here/with-resource.py" build ./gradlew :app:assembleDebug "$@" ;;
  bazel) shift; exec python3 "$here/with-resource.py" build bazel "$@" ;;
  *) echo "usage: check.sh changed|rust [--workspace|-p CRATE ...]|clippy [--workspace|-p CRATE ...]|rust-doc [...]|web|iphone|android [GRADLE OPTIONS]|bazel COMMAND [...]" >&2; exit 2 ;;
esac
