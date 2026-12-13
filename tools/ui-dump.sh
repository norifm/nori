#!/usr/bin/env bash
# A fresh accessibility tree without waiting for an animating player to go idle.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
# The SDK Gradle builds with (local.properties), unless the environment names one.
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$(sed -n 's/^sdk\.dir=//p' "$here/../local.properties")}}"
out="$here/../build/ui-dump"
if [ ! -f "$out/classes.dex" ] || [ "$here/UiDump.java" -nt "$out/classes.dex" ]; then
  if [ "${1:-}" != --build ]; then
    python3 "$here/with-resource.py" build bash "$0" --build
  else
    mkdir -p "$out/classes"
    android_jar=$(find "$sdk/platforms" -maxdepth 2 -name android.jar | sort -V | tail -1)
    javac --release 8 -Xlint:-options -cp "$android_jar" -d "$out/classes" "$here/UiDump.java"
    d8=$(find "$sdk/build-tools" -maxdepth 2 -name d8 | sort -V | tail -1)
    "$d8" --min-api 26 --output "$out" "$out/classes/dev/nori/tools/UiDump.class"
  fi
fi
[ "${1:-}" != --build ] || exit 0
dex_sha=$(sha256sum "$out/classes.dex" 2>/dev/null || shasum -a 256 "$out/classes.dex")
dex_sha=${dex_sha%% *}
# Named on the device by its digest, so every checkout runs its own dumper; pushed under another name and
# moved, so a file of that name is whole.
dex="/data/local/tmp/nori-ui-dump-$dex_sha.dex"
dump="CLASSPATH=$dex app_process /system/bin dev.nori.tools.UiDump"
push_dex() {
  adb push "$out/classes.dex" "$dex.$$.part" >/dev/null 2>&1
  adb shell -n "mv $dex.$$.part $dex" >/dev/null 2>&1
}
# On the API 36 test emulator, keep one accessibility connection for the search checks.
# Send requests through the FIFO and read replies from the pipe until the test exits.
if [ "${1:-}" = --session ]; then
  shift
  adb shell -n "[ -f $dex ]" || push_dex
  session=$(mktemp -d)
  trap 'rm -f "$session/in"; rmdir "$session"' EXIT
  mkfifo "$session/in"
  # shellcheck disable=SC2094 # The two ends of the FIFO belong to separate processes.
  adb shell -T "exec env $dump session" <"$session/in" |
    (
      # The local music proxy can keep the pipe open after the test exits.
      trap 'printf "quit\n" >&8' EXIT
      NORI_UI_SESSION=1 "$@"
    ) 9<&0 8>"$session/in" </dev/null
  exit 0
fi
run_action() {
  local rc=0 command reply
  if [ "${NORI_UI_SESSION:-}" = 1 ]; then
    printf '%s\n' "$*" >&8
    IFS= read -r -d '' reply <&9
    [ -n "$reply" ] || exit 1
    [[ $1 != dump || $reply == '<?xml'* ]] || exit 1
    printf '%s\n' "$reply"
    exit 0
  fi
  printf -v command "'%s' " "$@"
  adb shell -n "[ -f $dex ] || exit 99; exec env $dump $command" || rc=$?
  if [ "$rc" -eq 99 ]; then
    push_dex
    exec adb shell -n "$dump $command"
  fi
  exit "$rc"
}
# The actions go through `adb shell`, which returns the action's exit status; `adb exec-out` returns 0.
if [ "${1:-}" = --click ] || [ "${1:-}" = --long-click ]; then
  case "${2:-}" in text|content-desc) ;; *) echo "expected text or content-desc" >&2; exit 2 ;; esac
  [[ "${4:-1}" =~ ^[1-9][0-9]*$ ]] || exit 2
  encoded=$(printf '%s' "$3" | base64 | tr -d '\n')
  action=${1#--}
  run_action "$action" "$2" "$encoded" "${4:-1}"
fi
if [ "${1:-}" = --ime-enter ]; then
  run_action "ime-enter"
fi
if [ "${1:-}" = --set-text ]; then
  encoded=$(printf '%s' "${2:-}" | base64 | tr -d '\n')
  run_action set-text "$encoded"
fi
if [ "${NORI_UI_SESSION:-}" = 1 ]; then run_action dump; fi
tree=$(adb exec-out "[ -f $dex ] && $dump || true")
if [[ "$tree" != '<?xml'* ]]; then
  push_dex
  tree=$(adb exec-out "$dump")
fi
[[ "$tree" == '<?xml'* ]] || { echo "no accessibility snapshot: $tree" >&2; exit 1; }
printf '%s\n' "$tree"
