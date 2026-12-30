#!/usr/bin/env bash
# On the Linux x64 test runner, prepare Google's SDK packages independently of one another.
set -euo pipefail
cd "$RUNNER_TEMP"

unpack() {
  local url=$1 checksum=$2 folder=$3 target=$4 zip=${1##*/}
  # A dropped connection (curl's 18, 56 or 92) counts as a retry only with --retry-all-errors.
  time curl -fsSL --retry 4 --retry-all-errors "https://dl.google.com/android/repository/$url" -o "$zip"
  echo "$checksum  $zip" | sha256sum --check
  time unzip -q "$zip"
  rm "$zip"
  if [[ -n ${5:-} ]]; then grep -Fx "Pkg.Revision = $5" "$folder/source.properties"; fi
  mkdir -p "$(dirname "$target")"
  mv -T "$folder" "$target"
}

case "$1" in
  ndk)
    unpack android-ndk-r28c-linux.zip dfb20d396df28ca02a8c708314b814a4d961dc9074f9a161932746f815aa552f \
      android-ndk-r28c "$ANDROID_HOME/ndk/$2" "$2"
    ;;
  emulator)
    # Leave license acceptance and incomplete installations to sdkmanager in test-avd.sh.
    [[ -s "$ANDROID_HOME/licenses/android-sdk-license" ]] || exit 0
    image="$ANDROID_HOME/system-images/android-36/default/x86_64"
    if [[ ! -d "$image" ]]; then
      unpack sys-img/android/x86_64-36_r02.zip e1b9d9fb665001ef27b16e57d8762a2d54aec6bff617e17506edb8676667b9da \
        x86_64 "$image" &
      download=$!
    fi
    # avdmanager requires the emulator's SDK package registration before creating a device.
    if [[ ! -x "$ANDROID_HOME/emulator/emulator" ]]; then
      # sdkmanager does not download a damaged archive again.
      for try in 1 2 3; do
        if (set +o pipefail; yes 2>/dev/null | "$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" emulator >/dev/null); then break; fi
        if ((try == 3)); then exit 1; fi
        sleep $((try * 5))
      done
    fi
    if [[ -n ${download:-} ]]; then wait "$download"; fi
    ;;
  *) exit 2 ;;
esac
