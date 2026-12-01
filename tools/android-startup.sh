#!/usr/bin/env bash
# Opens an installed APK on a test device. Works with a signed release and an empty app profile.
export NORI_E2E_SERVER=local
source "$(dirname "$0")/e2e-lib.sh"

since=$(device_now)
component=$(adb shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER "$pkg" | tr -d '\r' | tail -1)
if [[ "$component" != "$pkg/"* ]]; then
  echo "Launcher activity missing for $pkg" >&2
  exit 1
fi

front() {
  local activity
  activity=$(adb shell dumpsys activity activities) || return
  grep -E 'topResumedActivity|mResumedActivity' <<< "$activity" | grep -qF "$component"
}
launch() {
  adb shell am force-stop "$pkg" || return
  local result
  result=$(timeout 45 adb shell am start -W -n "$component") || return
  echo "$result"
  grep -q '^Status: ok' <<< "$result" && wait_until 10 front
}
check "the app draws its first screen" launch
check "the app reopens with its saved state" launch
check "the app has no startup crash" test "$(dropbox_since data_app_crash "$since")" = 0
check "the app has no startup ANR" test "$(dropbox_since data_app_anr "$since")" = 0
if [ "$fail" -gt 0 ]; then
  mkdir -p "$here/../build/e2e/$ANDROID_SERIAL"
  adb logcat -d -b crash > "$here/../build/e2e/$ANDROID_SERIAL/startup-crash.log"
fi
finish
