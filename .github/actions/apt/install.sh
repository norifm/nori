#!/usr/bin/env bash
set -eo pipefail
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
if [[ "${WARM:-}" == true ]]; then
  if "${apt[@]}" --no-download install -y --no-install-recommends "${requested[@]}"; then
    echo "Installed from cached Ubuntu indexes and packages"
    exit 0
  fi
  echo "Incomplete package cache. Refreshing Ubuntu indexes."
fi
"${apt[@]}" -o APT::Update::Error-Mode=any update
"${apt[@]}" install -y --no-install-recommends "${requested[@]}"
if [[ "$GITHUB_REF" == refs/heads/master ]]; then
  "${apt[@]}" autoclean
  sudo find "$debs" -maxdepth 1 -name '*.deb' -exec chmod a+r {} +
  echo "key=$PREFIX-$(find "$debs" -maxdepth 1 -name '*.deb' -printf '%f\n' | sort | sha256sum | cut -c1-16)" >> "$GITHUB_OUTPUT"
fi
