#!/usr/bin/env bash
# CI selects workspace packages, binaries and tests by name. A deps() or rdeps() filter would
# need the full graph, which makes Cargo unpack dependencies for clients the job won't build.
set -euo pipefail
metadata="$RUNNER_TEMP/cargo-metadata.json"
cargo metadata --locked --format-version=1 --all-features --no-deps > "$metadata"
# With a record of the programs that passed, only the others run.
if [[ -n "${NORI_TESTED:-}" ]]; then
  exec python3 tools/tested.py "$NORI_TESTED" "$metadata" "$@"
fi
exec cargo nextest run --cargo-metadata "$metadata" "$@"
