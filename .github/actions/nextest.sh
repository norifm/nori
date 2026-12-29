#!/usr/bin/env bash
# CI selects workspace packages, binaries and tests by name. A deps() or rdeps() filter would
# need the full graph, which makes Cargo unpack dependencies for clients the job won't build.
set -euo pipefail
metadata="$RUNNER_TEMP/cargo-metadata.json"
cargo metadata --locked --format-version=1 --all-features --no-deps > "$metadata"
# Keep the workspace's features but compile only this shard's targets. Reuse
# nextest's metadata so a failed listing can't silently drop integration tests.
targets=()
case "${NORI_TEST_SHARD:-}" in
  1) targets=(--test engine) ;;
  2)
    targets=(--bins)
    tests=$(jq -r '[.packages[].targets[] | select(.kind == ["test"] and .name != "engine") | .name] | unique[]' "$metadata")
    while IFS= read -r test; do
      if [[ -n $test ]]; then targets+=(--test "$test"); fi
    done <<< "$tests"
    ;;
  # --lib overrides test = false on the wasm-only library.
  3) targets=(--lib --exclude nori-web) ;;
esac
set -- "$@" "${targets[@]}"
# With a record of the programs that passed, only the others run.
if [[ -n "${NORI_TESTED:-}" ]]; then
  exec python3 tools/tested.py "$NORI_TESTED" "$metadata" "$@"
fi
exec cargo nextest run --cargo-metadata "$metadata" "$@"
