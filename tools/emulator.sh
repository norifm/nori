#!/usr/bin/env bash
# Run an existing AVD headless (tools/test-avd.sh makes nori-test); choose a distinct even port for each worker.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
if [ "${1:-}" = --leased ]; then shift; else
  exec python3 "$here/with-resource.py" "device:emulator-${2:-5554}" bash "$0" --leased "$@"
fi
avd="${1:?usage: tools/emulator.sh <avd> [port]}"; port="${2:-5554}"
[[ "$port" =~ ^[0-9]+$ ]] && [ $((port % 2)) -eq 0 ] || { echo "use an even emulator port" >&2; exit 2; }
serial="emulator-$port"
if adb -s "$serial" get-state >/dev/null 2>&1; then
  echo "$serial is already running"
  exit 0
fi
# The SDK Gradle builds with (local.properties), unless the environment names one.
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$(sed -n 's/^sdk\.dir=//p' "$here/../local.properties")}}"
mkdir -p "$here/../build/emulators"
# A Mac draws with its GPU. Linux without a display draws in software: qemu's host renderer crashes
# there (SIGSEGV in RenderThread), and so does its GL path when an app draws certain screens (the player
# on its side), unless apps draw through Vulkan (set after boot below).
# Vulkan's commands then go without their global numbering: a cover uploaded while a frame is drawn takes a number
# and waits for the driver's lock, which the frame holds until the host has seen that number, so the app hangs.
if [ "$(uname)" = Darwin ]; then graphics=(-gpu host); else
  graphics=(-gpu swiftshader_indirect -feature -VulkanQueueSubmitWithCommands)
fi
# Both the emulator and its idle watcher append to the log.
: > "$here/../build/emulators/$serial.log"
nohup "$sdk/emulator/emulator" \
  -avd "$avd" -port "$port" "${graphics[@]}" -no-window -no-audio -no-boot-anim \
  -no-snapshot-save >> "$here/../build/emulators/$serial.log" 2>&1 < /dev/null &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
deadline=$((SECONDS + ${NORI_EMULATOR_BOOT_TIMEOUT:-120}))
until [ "$(adb -s "$serial" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ]; do
  kill -0 "$pid" 2>/dev/null || { cat "$here/../build/emulators/$serial.log" >&2; exit 1; }
  [ "$SECONDS" -lt "$deadline" ] || { echo "$serial did not boot" >&2; exit 1; }
  sleep 0.3
done
trap - EXIT
# A system app that stops answering on a loaded machine (System UI) would put its dialog over nori and take the
# focus. Set right after boot, since a dialog already up stays. nori's own crashes and ANRs are checked from the
# dropbox, not from dialogs.
adb -s "$serial" shell settings put global hide_error_dialogs 1
# Read by each app process as it starts; gone after a reboot, which only this script does.
[ "$(uname)" = Darwin ] || adb -s "$serial" shell setprop debug.hwui.renderer skiavk
# Give the memory back once nobody uses it. A check holds the device's lease, so a long one is never cut short.
idle="${NORI_EMULATOR_IDLE_MINUTES:-120}"
if [ "$idle" != 0 ]; then
  nohup python3 "$here/emulator-idle.py" "$serial" "$pid" "$idle" \
    >> "$here/../build/emulators/$serial.log" 2>&1 < /dev/null &
fi
echo "$serial ready ($avd)"
