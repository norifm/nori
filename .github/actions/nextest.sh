#!/usr/bin/env bash
# CI selects workspace packages, binaries and tests by name. A deps() or rdeps() filter would
# need the full graph, which makes Cargo unpack dependencies for clients the job won't build.
set -euo pipefail
metadata="$RUNNER_TEMP/cargo-metadata.json"
cargo metadata --locked --format-version=1 --all-features --no-deps > "$metadata"
run_tests() {
  if [[ -n "${NORI_TESTED:-}" ]]; then
    python3 tools/tested.py "$NORI_TESTED" "$metadata" "$@"
  else
    cargo nextest run --cargo-metadata "$metadata" "$@"
  fi
}

# Keep the workspace's features but compile only this shard's targets. Reuse
# nextest's metadata so a failed listing can't silently drop integration tests.
targets=()
case "${NORI_TEST_SHARD:-}" in
  1)
    targets=(--test engine)
    # Full runs have room here for AutoMix and the player pipeline. Focused
    # runs can skip this job, so keep those suites on their original runners.
    if [[ -z ${NORI_FOCUSED:-} ]]; then
      run_tests --locked -p nori-mix --all-features --lib
      targets+=(--test pipeline)
    fi
    # A small engine edit otherwise recompiles the entire integration binary.
    # CARGO_INCREMENTAL overrides even package settings, so scope this to the
    # engine library and its tests. Keep all their dependencies nonincremental.
    unset CARGO_INCREMENTAL
    targets+=(--config profile.test.incremental=false --config profile.test.package.nori-engine.incremental=true)
    ;;
  2)
    # Keep workspace feature resolution, but leave unrelated binaries unlinked.
    # Checks passes exact package names. Release builds have no filter.
    flags=$(jq -r --arg filter "${NORI_FOCUSED:-}" '
      ($filter | split(" | ")) as $packages |
      [.packages[] | select($filter == "" or (.name as $name | $packages | index("package(\($name))"))) |
       .targets[] | if .kind == ["bin"] then (if $filter == "" then "--bins" else "--bin=" + .name end)
       elif .kind == ["test"] and .name != "engine" and ($filter != "" or .name != "pipeline") then "--test=" + .name
       else empty end] | unique[]' "$metadata")
    while IFS= read -r flag; do
      if [[ -n $flag ]]; then targets+=("$flag"); fi
    done <<< "$flags"
    # Cargo with no target flags would build every test, including the engine.
    if [[ ${#targets[@]} == 0 ]]; then echo "Missing integration test targets" >&2; exit 1; fi
    ;;
  # --lib overrides test = false on the wasm-only library.
  3)
    targets=(--lib --exclude nori-web)
    # Focused runs can omit the engine job entirely.
    if [[ -z ${NORI_FOCUSED:-} ]]; then targets+=(--exclude nori-mix); fi
    ;;
esac
run_tests "$@" "${targets[@]}"
