#!/usr/bin/env bash
set -eo pipefail
tree="$HOME/apt-tree.tar.zst"
if [[ "${UNPACKED:-}" == true ]]; then
  zstd -dc "$tree" | sudo tar --numeric-owner -xpf - -C /
  rm "$tree"
  exit 0
fi
# man-db rebuilds its index after every install, which takes minutes on a runner.
sudo rm -f /var/lib/man-db/auto-update
sources=(/etc/apt/sources.list.d)
[ -f /etc/apt/sources.list ] && sources+=(/etc/apt/sources.list)
case "$RUNNER_ARCH" in
  ARM*) archive=http://ports.ubuntu.com/ubuntu-ports/ offsite=http://mirrors.ocf.berkeley.edu/ubuntu-ports/ ;;
  *) archive=http://archive.ubuntu.com/ubuntu/ offsite=http://mirrors.edge.kernel.org/ubuntu/ ;;
esac
# Use a private Ubuntu source so an unrelated runner feed cannot break apt update.
# APT includes the mirror file's absolute path in its index filenames.
dir="$RUNNER_TEMP/nori-apt"
mkdir -p "$dir/lists/partial"
# Keep the runner's regional mirrors when present, with a fallback outside ubuntu.com.
list=$(grep -rhoE 'mirror\+file:[^[:space:]]+' "${sources[@]}" | head -1 | sed 's/^mirror+file://' || true)
if [ -f "$list" ]; then
  cat "$list" > "$dir/mirrors.txt"
else
  mirror=$(grep -rhoE 'https?://[a-z0-9.-]*archive\.ubuntu\.com/ubuntu/?|https?://ports\.ubuntu\.com/ubuntu-ports/?' "${sources[@]}" | head -1 || true)
  if [ -n "$mirror" ] && [ "${mirror%/}" != "${archive%/}" ]; then
    printf '%s\tpriority:1\n' "${mirror%/}/" > "$dir/mirrors.txt"
  fi
  printf '%s\tpriority:2\n' "$archive" >> "$dir/mirrors.txt"
fi
printf '%s\tpriority:9\n' "$offsite" >> "$dir/mirrors.txt"
# shellcheck source=/dev/null
. /etc/os-release
cat > "$dir/ubuntu.sources" <<EOF
Types: deb
Targets: Packages
URIs: mirror+file:$dir/mirrors.txt
Suites: $VERSION_CODENAME $VERSION_CODENAME-updates $VERSION_CODENAME-security
Components: main universe
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
EOF
debs="$HOME/apt-debs"
mkdir -p "$debs/partial"
apt=(sudo apt-get -o Dir::Etc::sourcelist="$dir/ubuntu.sources" -o Dir::Etc::sourceparts=-
     -o Dir::State::lists="$dir/lists" -o Dir::Cache::Archives="$debs"
     -o Acquire::Retries=2 -o Acquire::http::Timeout=10)
read -ra requested <<< "$PACKAGES"
# A mirror that crawls instead of failing never times out in apt. Give each one a minute, then go on from what it
# sent with the next one first.
fetch() {
  for _ in 1 2 3; do
    "${apt[0]}" timeout 60 "${apt[@]:1}" "$@" && return
    { tail -n +2 "$dir/mirrors.txt"; head -n 1 "$dir/mirrors.txt"; } |
      awk '{ print $1 "\tpriority:" NR }' > "$dir/mirrors.next"
    mv "$dir/mirrors.next" "$dir/mirrors.txt"
    echo "Trying the next Ubuntu mirror: $(head -n 1 "$dir/mirrors.txt")"
  done
  "${apt[@]}" "$@"
}
if [[ "${WARM:-}" == true ]]; then
  if "${apt[@]}" --no-download install -y --no-install-recommends "${requested[@]}"; then
    echo "Installed from cached Ubuntu indexes and packages"
    exit 0
  fi
  echo "Incomplete package cache. Refreshing Ubuntu indexes."
fi
fetch -o APT::Update::Error-Mode=any update
echo "index=$INDEX-$(cat "$dir"/lists/*_InRelease | sha256sum | cut -c1-16)" >> "$GITHUB_OUTPUT"
fetch install -y --download-only --no-install-recommends "${requested[@]}"
touch "$dir/before"
"${apt[@]}" install -y --no-install-recommends "${requested[@]}"
if [[ "${ARCHIVE:-}" == true ]]; then
  # dpkg keeps the packages' own times, so what it wrote shows in the change times. This includes what the
  # packages' scripts generated: the library and font caches, the GTK schemas, and dpkg's own database.
  sudo find /usr /etc /opt /var/lib /var/cache/fontconfig -xdev -newercm "$dir/before" -print0 |
    sudo tar --null --no-recursion --numeric-owner -T - -cf - | zstd -q -T0 -9 --long=27 -o "$tree"
  echo "archived=true" >> "$GITHUB_OUTPUT"
fi
if [[ "$GITHUB_REF" == refs/heads/master ]]; then
  "${apt[@]}" autoclean
  sudo find "$debs" -maxdepth 1 -name '*.deb' -exec chmod a+r {} +
  echo "key=$PREFIX-$(find "$debs" -maxdepth 1 -name '*.deb' -printf '%f\n' | sort | sha256sum | cut -c1-16)" >> "$GITHUB_OUTPUT"
fi
