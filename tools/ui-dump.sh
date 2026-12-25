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
# `--session <command>`: run the command with one accessibility connection kept open for the ui-dump.sh calls it
# makes, which then take some 20 ms and not a second to connect. They send requests through one FIFO and read
# replies from another; by name, as feature-e2e.sh has its own use for file descriptors. `adb root` ends the
# connection, so it is made again.
keep_session() { # keep_session <pid of the command>
  local server='' job began=0 lost=$SECONDS short=0
  exec </dev/null >/dev/null 2>&1
  # A connection that ends is no error here.
  set +e
  trap 'end_session; exit 0' TERM HUP
  end_session() {
    for job in $(jobs -pr); do kill "$job"; done
    rm -rf "$session"
  }
  # Has a call that still waits for its reply look again, and ends a reply that was cut off.
  look_again() {
    echo >>"$session/ended"
    # By itself, as a reply nobody read can have filled the FIFO.
    printf '\0' >&6 &
  }
  while kill -0 "$1"; do
    if [ -n "$server" ] && ! kill -0 "$server"; then
      server='' lost=$SECONDS
      if [ $((lost - began)) -lt 3 ]; then short=$((short + 1)); else short=0; fi
      # Three that end at once: it doesn't work here, and each call connects by itself.
      [ "$short" -lt 3 ] || rm -f "$session/in"
      look_again
    fi
    if [ -z "$server" ] && [ -p "$session/in" ]; then
      if [ "$(adb get-state)" = device ]; then
        began=$SECONDS
        adb shell -T "exec env $dump session" <&5 >&6 5>&- 6>&- &
        server=$!
      elif [ $((SECONDS - lost)) -ge 30 ]; then
        rm -f "$session/in"
        look_again
      fi
    fi
    sleep 0.2
  done
  end_session
}
if [ "${1:-}" = --session ]; then
  shift
  # Reading the screen afresh over an open connection (UiAutomation.clearCache) came with Android 14.
  if [ "$(adb shell -n getprop ro.build.version.sdk | tr -d '\r')" -ge 34 ]; then
    adb shell -n "[ -f $dex ]" || push_dex
    session=$(mktemp -d "${TMPDIR:-/tmp}/nori-ui.XXXXXX")
    mkfifo "$session/in" "$session/out"
    : >"$session/ended"
    # Open both ways, so that neither end sees the other close between two calls, and before the first call: what
    # it writes is lost if nothing else has the FIFO open.
    exec 5<>"$session/in" 6<>"$session/out"
    keep_session $$ &
    exec 5>&- 6>&-
    export NORI_UI_SESSION="$session"
  else
    export NORI_UI_SESSION=0
  fi
  exec "$@"
fi
# Prints the session's reply, empty when the action failed or none came. Fails itself without a session.
ask_session() {
  local reply ended='' asked=no now left end=$((SECONDS + 10))
  while [ -p "${NORI_UI_SESSION:-}/in" ]; do
    left=$((end - SECONDS))
    # Another connection could not open beside the session's.
    [ "$left" -gt 0 ] || return 0
    now=$(wc -c <"$NORI_UI_SESSION/ended")
    # Again after a new connection: UiDump acts once on a request it gets twice.
    if [ "$asked" = no ] || [ "$now" != "$ended" ]; then
      printf '%s %s\n' "$$" "$*" 1<>"$NORI_UI_SESSION/in"
      asked=yes ended=$now
    fi
    IFS= read -r -d '' -t "$left" reply 0<>"$NORI_UI_SESSION/out" || continue
    # Whole, and not one that an earlier call gave up on.
    [[ $reply == "$$"$'\n'*$'\n'"$$" ]] || continue
    reply=${reply#*$'\n'}
    printf '%s' "${reply%$'\n'*}"
    return 0
  done
  return 1
}
run_action() {
  local rc=0 command reply
  if reply=$(ask_session "$@"); then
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
if [ -p "${NORI_UI_SESSION:-}/in" ]; then run_action dump; fi
tree=$(adb exec-out "[ -f $dex ] && $dump || true")
if [[ "$tree" != '<?xml'* ]]; then
  push_dex
  tree=$(adb exec-out "$dump")
fi
[[ "$tree" == '<?xml'* ]] || { echo "no accessibility snapshot: $tree" >&2; exit 1; }
printf '%s\n' "$tree"
