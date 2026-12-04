#!/usr/bin/env bash
# One heavy host check at a time across worktrees; test selection stays Cargo's.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/.."
# A new worktree's first check starts from a copy of the closest finished build.
case "${1:-}" in rust|changed|clippy|rust-doc|web|ipod|android) python3 "$here/seed-target.py" ;; esac
case "${1:-}" in
  rust) shift; exec python3 "$here/with-resource.py" build cargo nextest run --build-jobs 4 --test-threads 4 "$@" ;;
  # Tests and clippy of the crates this worktree's change reaches (tools/affected.py), against where it
  # left master; the whole workspace when the change reaches every crate. Builds with --workspace so
  # dependency features match the warm workspace build instead of recompiling dependencies.
  changed)
    base=$(git merge-base origin/master HEAD)
    tests=$( { git diff --name-only "$base"; git ls-files --others --exclude-standard; } | python3 "$here/affected.py" --tests)
    python3 "$here/with-resource.py" build cargo nextest run --build-jobs 4 --test-threads 4 --workspace --no-tests=pass ${tests:+-E "$tests"}
    exec python3 "$here/with-resource.py" build cargo clippy -j4 --workspace --all-targets -- -D warnings ;;
  clippy) shift; exec python3 "$here/with-resource.py" build cargo clippy -j4 --all-targets "$@" -- -D warnings ;;
  rust-doc) shift; exec python3 "$here/with-resource.py" build cargo test -j4 --doc "$@" ;;
  web)
    # CI's wasm clippy, both modules, with web/build.sh's clang for the wasm C parts.
    . "$here/wasm-clang.sh"
    wasm_clang || exit 1
    for f in "" --no-default-features; do
      python3 "$here/with-resource.py" build cargo clippy -j4 --target wasm32-unknown-unknown -p nori-web --all-targets $f -- -D warnings
    done ;;
  # The iPod's host, without the desktop parts a workspace build turns on.
  ipod) exec python3 "$here/with-resource.py" build cargo clippy -j4 -p nori-ios --all-targets -- -D warnings ;;
  android) shift; exec python3 "$here/with-resource.py" build ./gradlew :app:assembleDebug "$@" ;;
  bazel) shift; exec python3 "$here/with-resource.py" build bazel "$@" ;;
  *) echo "usage: check.sh changed|rust [--workspace|-p CRATE ...]|clippy [--workspace|-p CRATE ...]|rust-doc [...]|web|ipod|android [GRADLE OPTIONS]|bazel COMMAND [...]" >&2; exit 2 ;;
esac
