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
    android_jar=$(find "$sdk/platforms" -name android.jar | sort -V | tail -1)
    javac --release 8 -Xlint:-options -cp "$android_jar" -d "$out/classes" "$here/UiDump.java"
    d8=$(find "$sdk/build-tools" -name d8 | sort -V | tail -1)
    "$d8" --min-api 26 --output "$out" "$out/classes/dev/nori/tools/UiDump.class"
  fi
fi
[ "${1:-}" != --build ] || exit 0
dex_sha=$(sha256sum "$out/classes.dex" 2>/dev/null || shasum -a 256 "$out/classes.dex")
dex_sha=${dex_sha%% *}
push_dex() {
  adb push "$out/classes.dex" /data/local/tmp/nori-ui-dump.dex >/dev/null 2>&1
  adb shell -n "printf '%s' '$dex_sha' > /data/local/tmp/nori-ui-dump.sha" >/dev/null 2>&1
}
run_action() {
  local rc=0
  adb shell -n "[ \"\$(cat /data/local/tmp/nori-ui-dump.sha 2>/dev/null)\" = '$dex_sha' ] || exit 99; exec env CLASSPATH=/data/local/tmp/nori-ui-dump.dex app_process /system/bin dev.nori.tools.UiDump $1" || rc=$?
  if [ "$rc" -eq 99 ]; then
    push_dex
    exec adb shell -n "CLASSPATH=/data/local/tmp/nori-ui-dump.dex app_process /system/bin dev.nori.tools.UiDump $1"
  fi
  exit "$rc"
}
# The actions go through `adb shell`, which returns the action's exit status; `adb exec-out` returns 0.
if [ "${1:-}" = --click ] || [ "${1:-}" = --long-click ]; then
  case "${2:-}" in text|content-desc) ;; *) echo "expected text or content-desc" >&2; exit 2 ;; esac
  [[ "${4:-1}" =~ ^[1-9][0-9]*$ ]] || exit 2
  encoded=$(printf '%s' "$3" | base64 | tr -d '\n')
  action=${1#--}
  run_action "$action $2 '$encoded' ${4:-1}"
fi
if [ "${1:-}" = --ime-enter ]; then
  run_action "ime-enter"
fi
if [ "${1:-}" = --set-text ]; then
  encoded=$(printf '%s' "${2:-}" | base64 | tr -d '\n')
  run_action "set-text '$encoded'"
fi
tree=$(adb exec-out "[ \"\$(cat /data/local/tmp/nori-ui-dump.sha 2>/dev/null)\" = '$dex_sha' ] && CLASSPATH=/data/local/tmp/nori-ui-dump.dex app_process /system/bin dev.nori.tools.UiDump || true")
if [[ "$tree" != '<?xml'* ]]; then
  push_dex
  tree=$(adb exec-out 'CLASSPATH=/data/local/tmp/nori-ui-dump.dex app_process /system/bin dev.nori.tools.UiDump')
fi
[[ "$tree" == '<?xml'* ]] || { echo "no accessibility snapshot: $tree" >&2; exit 1; }
printf '%s\n' "$tree"
