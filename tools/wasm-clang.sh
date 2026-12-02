# Sourced by web/build.sh and tools/check.sh: wasm_clang exports CC_wasm32_unknown_unknown and
# AR_wasm32_unknown_unknown, for the C in nori-web's dependencies (SQLite), unless CC is set already. The
# first clang with a wasm32 target and llvm-ar beside it: Homebrew LLVM's, the newest NDK's in the Android
# SDK Gradle uses (ANDROID_HOME, ANDROID_SDK_ROOT, local.properties' sdk.dir, else ~/Library/Android/sdk
# or ~/Android/Sdk), then the clang on PATH. Apple's clang has no wasm32 target.
wasm_clang() {
  [ -z "${CC_wasm32_unknown_unknown:-}" ] || return 0
  local props sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}" found=() llvm cc
  props="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/local.properties"
  if [ -z "$sdk" ] && [ -f "$props" ]; then sdk=$(sed -n 's/^sdk\.dir=//p' "$props"); fi
  for d in "$HOME/Library/Android/sdk" "$HOME/Android/Sdk"; do
    if [ -z "$sdk" ] && [ -d "$d" ]; then sdk=$d; fi
  done
  # One missing is no failure of the script sourcing this (set -e, pipefail).
  if command -v brew >/dev/null && llvm=$(brew --prefix llvm 2>/dev/null); then found+=("$llvm/bin/clang"); fi
  if [ -n "$sdk" ]; then found+=("$(ls -d "$sdk"/ndk/*/toolchains/llvm/prebuilt/*/bin/clang 2>/dev/null | sort -V | tail -1 || true)"); fi
  found+=("$(command -v clang || true)")
  for cc in "${found[@]}"; do
    # grep reads all of it: with pipefail, -q could end clang on SIGPIPE and fail the test.
    if [ -x "$cc" ] && [ -x "$(dirname "$cc")/llvm-ar" ] && "$cc" --print-targets 2>/dev/null | grep wasm32 >/dev/null; then
      export CC_wasm32_unknown_unknown="$cc" AR_wasm32_unknown_unknown="$(dirname "$cc")/llvm-ar"
      return 0
    fi
  done
  echo "no clang with a wasm32 target (Homebrew LLVM, the Android NDK in ${sdk:-no Android SDK found}, or clang and llvm-ar on PATH): install one, or set CC_wasm32_unknown_unknown and AR_wasm32_unknown_unknown" >&2
  return 1
}
