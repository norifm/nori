#!/usr/bin/env bash
# Build this checkout with packaging/flatpak's manifest: every source is downloaded first, then everything,
# Skia too, is compiled without a network. Needs flatpak, its user remote "flathub" and org.flatpak.Builder.
#
#   tools/flatpak-source-build.sh DIR    # DIR gets the state, the build and the repo; keep it for a faster rerun
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mkdir -p "${1:?usage: tools/flatpak-source-build.sh DIR}" && cd "$1" && pwd)"
app=fm.nori.nori
manifest="$work/$app.yml"
python3 tools/flatpak.py --local-manifest "$manifest"
flatpak run --user --filesystem="$work" --filesystem="$PWD:ro" org.flatpak.Builder \
  --user --install-deps-from=flathub --force-clean --disable-rofiles-fuse \
  --mirror-screenshots-url=https://dl.flathub.org/media --compose-url-policy=full \
  --state-dir="$work/state" --repo="$work/repo" "$work/build" "$manifest"
flatpak run --user --filesystem="$work:ro" --command=flatpak-builder-lint org.flatpak.Builder \
  builddir "$work/build"
# The build saw the SDK's libraries; users only get the runtime's.
for bin in nori-desktop nori-cli nori-gtk; do
  libraries="$(flatpak run --user --filesystem="$work:ro" --command=ldd org.gnome.Platform//51 "$work/build/files/bin/$bin")"
  if grep "not found" <<<"$libraries"; then
    echo "$bin needs libraries the runtime lacks" >&2
    exit 1
  fi
done
echo "Built $app from source"
