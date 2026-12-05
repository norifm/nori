#!/usr/bin/env bash
# One heavy host check at a time across worktrees; test selection stays Cargo's.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/.."
queue() { python3 "$here/with-resource.py" "$@"; }
# Compiles holding the build lock, then tests holding only the test lock, so another worktree compiles meanwhile.
nextest() {
  queue build cargo nextest run --no-run --build-jobs 4 "$@"
  queue test cargo nextest run --build-jobs 4 --test-threads 4 "$@"
}
case "${1:-}" in
  rust) shift; nextest "$@" ;;
  # Tests and clippy of the crates this worktree's change reaches (tools/affected.py), against where it
  # left master; the whole workspace when the change reaches every crate. A change that reaches a crate
  # built with the desktop's libraries builds with --workspace, so dependency features match the warm
  # workspace build instead of recompiling dependencies; any other builds only its crates, so it needs
  # no desktop libraries.
  changed)
    base=$(git merge-base origin/master HEAD)
    changes=$( { git diff --name-only "$base"; git ls-files --others --exclude-standard; } )
    crates=$(python3 "$here/affected.py" <<< "$changes")
    if [ -n "$crates" ] && ! grep -qE -- '-p nori-(host|cli|desktop|desktop-ui|sign-in-window|output-cpal)( |$)' <<< "$crates"; then
      # shellcheck disable=SC2086 # one word per flag
      nextest --no-tests=pass $crates
      # shellcheck disable=SC2086
      queue build cargo clippy -j4 $crates --all-targets -- -D warnings
    fi
    tests=$(python3 "$here/affected.py" --tests <<< "$changes")
    nextest --workspace --no-tests=pass ${tests:+-E "$tests"}
    queue build cargo clippy -j4 --workspace --all-targets -- -D warnings ;;
  clippy) shift; queue build cargo clippy -j4 --all-targets "$@" -- -D warnings ;;
  rust-doc) shift; queue build cargo test -j4 --doc "$@" ;;
  android) shift; queue build ./gradlew :app:assembleDebug "$@" ;;
  bazel) shift; queue build bazel "$@" ;;
  *) echo "usage: check.sh changed|rust [--workspace|-p CRATE ...]|clippy [--workspace|-p CRATE ...]|rust-doc [...]|android [GRADLE OPTIONS]|bazel COMMAND [...]" >&2; exit 2 ;;
esac
