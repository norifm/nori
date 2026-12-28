#!/usr/bin/env bash
# Download artifacts another job of this run is still building, as soon as each is there:
#   wait-artifacts.sh FOLDER JOB ARTIFACT...
# Stops when a job whose name matches the regular expression JOB fails. A called workflow's job is named
# "caller / job". Needs GH_TOKEN with actions: read.
set -euo pipefail
folder=$1 job=$2
shift 2
run="repos/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"
deadline=$((SECONDS + 2400))
for name in "$@"; do
  until [[ -n $(gh api "$run/artifacts?name=$name" --jq '.artifacts[0].id // empty') ]]; do
    failed=$(gh api --paginate "$run/jobs?per_page=100" --jq ".jobs[]
      | select(.name | test(\"$job\")) | select(.conclusion | IN(\"failure\", \"cancelled\", \"timed_out\")) | .name") || failed=
    if [[ -n $failed ]]; then
      echo "::error::$failed failed, so there is no $name"
      exit 1
    fi
    if ((SECONDS > deadline)); then
      echo "::error::Timed out waiting for $name"
      exit 1
    fi
    sleep 4
  done
  # GitHub sometimes lists an artifact a moment before it can be downloaded.
  mkdir -p "$folder"
  for try in 1 2 3 4 5; do
    fresh=$(mktemp -d)
    if gh run download "$GITHUB_RUN_ID" --repo "$GITHUB_REPOSITORY" --name "$name" --dir "$fresh"; then break; fi
    if ((try == 5)); then exit 1; fi
    sleep $((try * 2))
  done
  cp -R "$fresh/." "$folder/"
  rm -rf "$fresh"
  echo "$name after ${SECONDS}s"
done
