#!/usr/bin/env bash
# GitHub Actions starts a new shell for each step. A pipe carries the result across steps.
set -euo pipefail
action=$1
name=$2
shift 2
status="$RUNNER_TEMP/$name-status"
log="$RUNNER_TEMP/$name-setup.log"
case "$action" in
  start)
    mkfifo "$status"
    (
      trap 'echo "$?" > "$status"' EXIT
      time "$@"
    ) </dev/null > "$log" 2>&1 &
    ;;
  wait)
    result=$(timeout 10m cat "$status") || result=$?
    cat "$log"
    if [[ "$result" != 0 ]]; then
      echo "::error::$name setup failed (status $result)"
      exit 1
    fi
    ;;
  *) exit 2 ;;
esac
