#!/usr/bin/env bash
# The local checks, queued across worktrees (tools/with-resource.py). A change is what differs from where
# HEAD left origin/master, untracked files included.
#   tools/check.sh         each commit: clippy of the crates the change reaches, tests of those it touches,
#                          the Kotlin compile when it touches Kotlin or what Kotlin calls
#   tools/check.sh land    once per batch, on the rebased master before pushing: tests of every crate the
#                          batch reaches; when it reaches Android, the debug APK and the smoke check
# Both run the tooling's tests when the change touches its Python.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here/.."
queue() { python3 "$here/with-resource.py" "$@"; }
# Compiles holding the build lock, then tests holding only the test lock, so another worktree compiles meanwhile.
nextest() {
  queue build cargo nextest run --no-run --build-jobs 4 "$@"
  queue test cargo nextest run --build-jobs 4 --test-threads 4 "$@"
}
# Kotlin, the Gradle build and the bindings' generator.
android_files='^(android/|crates/uniffi-bindgen/|gradle)|\.kts?$'
# Sets `changes`, one path per line, a moved file at both paths; exits when there are none.
read_changes() {
  base=$(git merge-base origin/master HEAD)
  changes=$(git diff --name-only --no-renames "$base" && git ls-files --others --exclude-standard)
  [ -n "$changes" ] || { echo "nothing differs from origin/master: nothing to check"; exit 0; }
}
# Whether the change touches Rust that Kotlin's bindings are made from: a file with uniffi exports, now or
# before the change.
ffi_changed() {
  local path
  while IFS= read -r path; do
    [[ $path == crates/*.rs ]] || continue
    { [ -f "$path" ] && grep -q uniffi "$path"; } || git show "$base:$path" 2>/dev/null | grep -q uniffi && return 0
  done <<< "$changes"
  return 1
}
tool_tests() {
  grep -qE '^tools/[^/]+\.py$' <<< "$changes" || return 0
  local test
  for test in tools/test-*.py; do python3 "$test"; done
}
# The smoke check on an attached emulator among those tools/device-check.sh leases from.
smoke() {
  local wanted="${NORI_E2E_DEVICES:-${ANDROID_SERIAL:-emulator-5554}}" serial attached=()
  command -v adb >/dev/null || { echo "SKIPPED the smoke check: adb is not on the PATH" >&2; return; }
  for serial in ${wanted//,/ }; do
    [ "$(adb -s "$serial" get-state 2>/dev/null)" != device ] || attached+=("$serial")
  done
  if [ ${#attached[@]} -eq 0 ]; then
    echo "SKIPPED the smoke check: no emulator or device attached as $wanted (start one with tools/emulator.sh, or set NORI_E2E_DEVICES)" >&2
    return
  fi
  NORI_E2E_DEVICES=$(IFS=,; echo "${attached[*]}") NORI_E2E_SERVER=local \
    "$here/device-check.sh" --install android/app/build/outputs/apk/debug/app-debug.apk smoke
}
case "${1:-}" in
  # tools/affected.py prints nothing when every crate is reached.
  "")
    read_changes
    tool_tests
    reached=$(python3 "$here/affected.py" <<< "$changes")
    touched=$(python3 "$here/affected.py" --touched <<< "$changes")
    # shellcheck disable=SC2086 # one word per flag
    queue build cargo clippy -j4 --all-targets ${reached:---workspace} -- -D warnings
    # shellcheck disable=SC2086
    nextest --no-tests=pass ${touched:---workspace}
    if grep -qE "$android_files|^crates/android/" <<< "$changes" || ffi_changed; then
      queue build ./gradlew :app:compileDebugKotlin -PrustTargets=arm64-v8a
    fi ;;
  land)
    read_changes
    tool_tests
    reached=$(python3 "$here/affected.py" <<< "$changes")
    # shellcheck disable=SC2086
    nextest --no-tests=pass ${reached:---workspace}
    if [ -z "$reached" ] || grep -qE -- '-p nori-android( |$)' <<< "$reached" || grep -qE "$android_files" <<< "$changes"; then
      # For the host's emulator ABI, Gradle's default for a debug build.
      queue build ./gradlew :app:assembleDebug
      smoke
    fi ;;
  android) shift; queue build ./gradlew :app:assembleDebug "$@" ;;
  bazel) shift; queue build bazel "$@" ;;
  *) echo "usage: check.sh [land | android [GRADLE OPTIONS] | bazel COMMAND [...]]" >&2; exit 2 ;;
esac
