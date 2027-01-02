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
    # Focused runs can omit this runner. Keep pipeline on the integration runner then.
    if [[ -z ${NORI_FOCUSED:-} ]]; then targets+=(--test pipeline); fi
    ;;
  2)
    # With pipeline on the engine runner, this job has room for AutoMix.
    # Only the workspace invocation below should build examples and doctests.
    if [[ -z ${NORI_FOCUSED:-} ]]; then
      NORI_WORKSPACE_CHECKS= run_tests --locked -p nori-mix --all-features --lib
    fi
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
    # Focused runs keep all selected library tests here.
    if [[ -z ${NORI_FOCUSED:-} ]]; then targets+=(--exclude nori-mix); fi
    ;;
esac
run_tests "$@" "${targets[@]}"
