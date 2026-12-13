#!/usr/bin/env bash
# Makes a release: a signed APK, the iPod's .ipa, checksums and notes, put on GitHub.
#
#   tools/release.sh                    prepare a version PR
#   tools/release.sh --from-pr NUMBER   run Full release on the merged PR, as a draft unless --live
#   tools/release.sh --build            only build, into build/release-<version>/, nothing leaves the machine
#   tools/release.sh --publish          build this version and publish it, no questions (for scripts)
#   tools/release.sh --live             with --publish or --from-pr: published rather than a draft
#   tools/release.sh --from DIR         publish verified artifacts built by release workers
#   tools/release.sh --abi arm64-v8a    the phones' APK alone
#   tools/release.sh --jni-libs DIR     the APK around a core already built, DIR/<abi>/ (the release workflow)
#   tools/release.sh --no-test          skip cargo test first
#   tools/release.sh --check-notes      only check this version's CHANGELOG.md section and Flatpak files (a beta needs neither)
#   tools/release.sh --no-hosts        build no desktop and CLI packages (those built already still go)
#   tools/release.sh --allow-untested-macos  acknowledge skipped Mac execution checks on Linux
#   tools/release.sh --docker-macos     build Mac packages in Docker even on a Mac
#   tools/release.sh --no-ipod          the APK alone, without the iPod app (built in Docker)
#   tools/release.sh --beta             a beta (0.5.2-beta.1) without asking: a GitHub prerelease, offered in
#                                       the app only to those who turned on Beta updates. Its notes are the
#                                       changes since the previous beta (or release), linking that beta,
#                                       written by tools/changelog.py; CHANGELOG.md is left alone, so the
#                                       release after it lists everything its betas had.
#
# The guided release prepares a PR from origin/master in a temporary worktree. After squash
# merge, --from-pr builds that commit on GitHub Actions. To publish locally, check out the
# merged commit and use --publish. Stable releases include a pinned Flatpak source manifest.
#
# By default there is one APK per ABI, each carrying only its own Rust core (a fraction of the size of
# one carrying them all): arm64-v8a is every phone of the last decade, armeabi-v7a is the 32-bit ones
# (older phones, Android TV boxes and sticks), x86_64 is emulators and Chromebooks.
#
# Leaves one directory holding everything a release page needs:
#
#   nori-music-<version>-<abi>.apk   one per ABI (only the --abi one with --abi)
#   nori-ipod-<version>.ipa     the iPod touch app (docs/developers/ipod-internals.md), fake-signed for AppSync
#   SHA256SUMS                  one line per file, as `sha256sum -c` wants it
#   RELEASE.txt                 version, commit, ABIs, size, signing certificate
#
# The APK is signed with nori-release.jks, through keystore.properties (both gitignored). The first
# run adopts this machine's Android debug key as that key (what every earlier build was signed with,
# so installed copies update in place), or creates a new one if there is none. That key is what lets
# a phone update rather than reinstall: lose it and every install has to be removed before the next
# release will go on. Keep a copy somewhere safe. The certificate is printed rather than assumed, so
# compare it with the last release before uploading.
#
# Publishing requires a clean revision on origin/master. It takes the
# release notes from the CHANGELOG section for this version, tags the commit, pushes it, and attaches
# the files to a GitHub release - a draft, so nothing is public until you press publish. --live skips
# the draft.
set -euo pipefail
tooling="$(cd "$(dirname "$0")/.." && pwd)"
cd "${NORI_RELEASE_WORKSPACE:-$tooling}"

ARG_COUNT=$#
ABI=arm64-v8a,armeabi-v7a,x86_64
RUN_TESTS=1
IPOD=1
HOSTS=1
PUBLISH=0
GUIDED=1
DRAFT=--draft
BETA=0
FROM=""
FROM_PR=""
CHECK_NOTES=0
JNI_LIBS=()
HOST_FLAGS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --abi) ABI="$2"; shift ;;
    --jni-libs) JNI_LIBS=(-PrustJniLibs="$(cd "$2" && pwd)"); shift ;;
    --no-test) RUN_TESTS=0; HOST_FLAGS+=(--no-test) ;;
    --no-ipod) IPOD=0 ;;
    --no-hosts) HOSTS=0 ;;
    --build) GUIDED=0 ;;
    --publish) PUBLISH=1; GUIDED=0 ;;
    --live) DRAFT="" ;;
    --beta) BETA=1 ;;
    --from-pr) FROM_PR="${2:?expected a release PR number}"; shift ;;
    --from) FROM="$2"; shift ;;
    --check-notes) CHECK_NOTES=1 ;;
    --allow-untested-macos) HOST_FLAGS+=(--allow-untested-macos) ;;
    --docker-macos) HOST_FLAGS+=(--docker-macos) ;;
    -h|--help) sed -n 2,43p "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done

die() { echo "$@" >&2; exit 1; }
checksum() {
  python3 - "$1" <<'PYSHA'
import hashlib, sys
with open(sys.argv[1], "rb") as f:
    digest = hashlib.sha256()
    for block in iter(lambda: f.read(1024 * 1024), b""):
        digest.update(block)
print(digest.hexdigest())
PYSHA
}

code_version() { sed -n 's/.*versionName = "\([^"]*\)".*/\1/p' android/app/build.gradle.kts | head -1; }
# a > b, as versions (0.3.10 is after 0.3.9, 0.5.2 after 0.5.2-beta.3)
newer() {
  python3 - "$1" "$2" <<'PY'
import sys
def key(v):
    core, _, beta = v.partition("-beta.")
    return tuple(int(n) for n in core.split(".")) + (int(beta) if beta else 99,)
sys.exit(0 if key(sys.argv[1]) > key(sys.argv[2]) else 1)
PY
}
is_beta() { [[ "$1" == *-beta.* ]]; }
VERSION_RE='^[0-9]+\.[0-9]+\.[0-9]+(-beta\.[1-9][0-9]?)?$'
# A release's notes are its CHANGELOG section; a beta's are written from the commits. A release is what
# Flathub and F-Droid build, so its metainfo, offline crate list and F-Droid notes match CHANGELOG.md and
# Cargo.lock.
notes_ready() {
  is_beta "$1" && return
  ./tools/changelog.py --notes "$1" >/dev/null ||
    die "CHANGELOG.md has no section for $1.
write one, or generate it:  tools/changelog.py --update && tools/changelog.py --release $1"
  python3 tools/flatpak.py --check-metainfo --check-sources >/dev/null ||
    die "the Flatpak files are out of date: python3 tools/flatpak.py --sync-metainfo --generate-sources, and commit"
  python3 tools/fdroid.py --check-changelogs >/dev/null ||
    die "F-Droid's notes are out of date: python3 tools/fdroid.py --sync-changelogs, and commit"
}
if [ -n "$FROM_PR" ]; then
  [[ "$ARG_COUNT" = 2 || ( "$ARG_COUNT" = 3 && -z "$DRAFT" ) ]] || die "usage: tools/release.sh --from-pr NUMBER [--live]"
  [[ "$FROM_PR" =~ ^[1-9][0-9]*$ ]] || die "expected a release PR number"
  sha=$(gh pr view "$FROM_PR" --json state,baseRefName,headRefName,mergeCommit --jq '
    select(.state == "MERGED" and .baseRefName == "master" and (.headRefName | startswith("release/v"))) | .mergeCommit.oid')
  [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || die "expected a release PR merged into master"
  draft=true
  [ -n "$DRAFT" ] || draft=false
  gh workflow run release.yml --ref master -f source="$sha" -f publish=true -f draft="$draft"
  echo "Full release requested for $sha (draft=$draft)"
  exit 0
fi
if [ "$CHECK_NOTES" = 1 ]; then
  notes_ready "$(code_version)"
  exit 0
fi

# Ignore the moving nightly tag when fetching release history.
fetch_master() {
  git fetch -q --no-tags origin refs/heads/master:refs/remotes/origin/master 'refs/tags/v*:refs/tags/v*'
}

# Work on the remote base even if the caller has a different branch checked out.
start_worktree() {
  original=$PWD
  scratch=$(mktemp -d)
  git worktree add -q --detach "$scratch" origin/master
  trap remove_worktree EXIT
  cd "$scratch"
}

remove_worktree() {
  cd "$original" && git worktree remove --force "$scratch"
}

open_release_pr() {
  local branch="release/v$1" title="build: release $1" remote url
  remote=$(git -C "$original" ls-remote origin "refs/heads/$branch")
  if [ -n "$remote" ]; then
    git -C "$original" fetch -q --no-tags origin "refs/heads/$branch:refs/remotes/origin/$branch"
    git diff --quiet "origin/$branch" -- || die "$branch already has different changes. Review it before retrying."
  else
    git commit -qam "$title"
    git -C "$original" push origin "$(git rev-parse HEAD):refs/heads/$branch"
  fi
  url=$(gh pr list --base master --head "$branch" --state open --json url --jq '.[0].url // empty')
  if [ -z "$url" ]; then
    url=$(gh pr create --base master --head "$branch" --title "$title" --body \
      "Prepare $1 for publication. Review the version and release notes, then squash after CI passes. The release will build the merged commit.")
  fi
  echo "$url"
  echo "After squash merge, run tools/release.sh --from-pr ${url##*/} for a draft, or add --live to publish."
}

# --- the guided release ------------------------------------------------------------
if [ "$GUIDED" = 1 ]; then
  [ -t 0 ] || die "the guided release asks questions: run it in a terminal, or use --build / --publish"
  command -v gh >/dev/null || die "releasing needs the GitHub CLI (gh) on PATH"
  gh auth status >/dev/null 2>&1 || die "gh is not logged in: run 'gh auth login'"
  fetch_master
  start_worktree

  current=$(code_version)
  # The newest release with a version: the nightly's tag is "nightly" and moves to the top each night.
  latest=$(gh release list --exclude-drafts --limit 20 --json tagName --jq '.[].tagName' 2>/dev/null | sed 's/^v//' | grep -E "$VERSION_RE" | head -1 || true)
  echo "latest release on GitHub:  ${latest:-none yet}"
  echo "version in the code:       $current"
  # A release made without the iPod app gets it added, if nothing but build, docs, tests or chores came since.
  ipa="nori-ipod-$current.ipa"
  assets=$(gh release view "v$current" --json assets --jq '.assets[].name' 2>/dev/null || true)
  if [ "$IPOD" = 1 ] && [ -n "$assets" ] && ! grep -qx "$ipa" <<< "$assets"; then
    if git log --format=%s "v$current..HEAD" | grep -vE '^(build|docs|test|chore):' >/dev/null; then
      echo "v$current has no iPod app, and the app changed since: it goes into the next release."
    else
      read -erp "v$current has no iPod app. build and add it? [Y/n] " a
      if [[ ! "$a" =~ ^[Nn] ]]; then
        ./tools/ipod.sh build || die "the iPod build failed (tools/ipod.sh build, needs Docker)"
        sums=$(mktemp -d)
        gh release download "v$current" -p SHA256SUMS -D "$sums"
        echo "$(checksum "build/ios/$ipa")  $ipa" >> "$sums/SHA256SUMS"
        gh release upload "v$current" "build/ios/$ipa" "$sums/SHA256SUMS" --clobber
        rm -rf "$sums"
        echo "done: $(gh release view "v$current" --json url --jq .url)"
        exit 0
      fi
    fi
  fi
  if [ "$BETA" = 0 ]; then
    read -erp "a (s)table release or a (b)eta? [s/b] " a
    [[ ! "$a" =~ ^[Bb] ]] || BETA=1
  fi
  # A version already in the code but not yet released is what a failed or first run left behind:
  # offer that. Otherwise the next patch after whichever of the two is further on.
  if ! gh release view "v$current" >/dev/null 2>&1 && { [ -z "$latest" ] || newer "$current" "$latest"; }; then
    suggest=$current
  else
    base=$current; [ -n "$latest" ] && newer "$latest" "$base" && base=$latest
    if [ "$BETA" = 1 ] && is_beta "$base"; then
      suggest="${base%-beta.*}-beta.$(( ${base##*-beta.} + 1 ))"
    elif is_beta "$base"; then
      suggest=${base%-beta.*}
    else
      IFS=. read -r ma mi pa <<< "$base"; suggest="$ma.$mi.$((pa + 1))"
      [ "$BETA" = 0 ] || suggest="$suggest-beta.1"
    fi
  fi
  echo "(the GitHub tag gets its v by itself: 0.3.3 is released as v0.3.3)"
  # -e: line editing, so an arrow key moves the cursor instead of typing an escape sequence.
  read -erp "new version [$suggest]: " new
  new=$(printf '%s' "$new" | tr -d '[:space:]'); new=${new#[vV]}
  new=${new:-$suggest}
  [[ "$new" =~ $VERSION_RE ]] || die "not a version: $new (want major.minor.patch, e.g. 0.3.3, or 0.3.3-beta.1)"
  [ -z "$latest" ] || newer "$new" "$latest" || die "$new is not after the latest release, $latest"
  ! gh release view "v$new" >/dev/null 2>&1 || die "a release v$new already exists on GitHub"

  [ "$new" = "$current" ] || tools/bump-version.sh "$new"
  # The version in the code never went out, and this one replaces it: its notes are this release's.
  if ! is_beta "$new" && [ "$new" != "$current" ] && ! gh release view "v$current" >/dev/null 2>&1 &&
     tools/changelog.py --notes "$current" >/dev/null 2>&1; then
    tools/changelog.py --retitle "$current" "$new"
    extra=$(tools/changelog.py 2>/dev/null)
    if [ "$extra" != "_Nothing user-visible._" ]; then
      echo "also since then, not yet in the notes - add what matters when you edit:"
      echo "$extra"
    fi
  fi
  if is_beta "$new"; then
    echo
    echo "---- beta notes for $new (the changes since the previous beta or release) ----"
    tools/changelog.py --beta "$new"
    echo "--------------------------------"
  else
    if ! tools/changelog.py --notes "$new" >/dev/null 2>&1; then
      tools/changelog.py --update
      tools/changelog.py --release "$new"
    fi
    echo
    echo "---- release notes for $new ----"
    tools/changelog.py --notes "$new"
    echo "--------------------------------"
    read -erp "edit them first? [y/N] " a
    if [[ "$a" =~ ^[Yy] ]]; then
      "${EDITOR:-nano}" CHANGELOG.md
      tools/changelog.py --notes "$new" >/dev/null || die "CHANGELOG.md lost its [$new] section"
    fi
    python3 tools/flatpak.py --sync-metainfo --generate-sources --release-tag "v$new"
    python3 tools/fdroid.py --sync-changelogs
    python3 tools/nix.py --check || die "packaging/nix/sources.json is out of sync; run python3 tools/nix.py --update"
  fi
  if [ -z "$(git status --porcelain)" ]; then
    echo "$new is already prepared on master. Run tools/release.sh --from-pr NUMBER with its merged release PR."
    exit 0
  fi
  read -erp "push release/v$new and open a PR for $new? [y/N] " a
  [[ "$a" =~ ^[Yy]$ ]] || exit 0
  # Keep the edited notes recoverable if the commit or push fails.
  trap 'echo "Release preparation failed. Your files are in $scratch" >&2' EXIT
  git add fastlane/metadata/android/en-US/changelogs
  open_release_pr "$new"
  trap remove_worktree EXIT
  exit 0
fi

version=$(code_version)
existing=0
commit=$(git rev-parse --short=10 HEAD 2>/dev/null || echo unknown)
if [ -n "$(git status --porcelain 2>/dev/null)" ]; then dirty=" (dirty)"; else dirty=""; fi

# Everything that would stop a publish is checked before the build rather than after it.
if [ "$PUBLISH" = 1 ]; then
  command -v gh >/dev/null || die "publishing needs the GitHub CLI (gh) on PATH"
  gh auth status >/dev/null 2>&1 || die "gh is not logged in: run 'gh auth login'"
  git remote get-url origin >/dev/null 2>&1 || die "this repository has no 'origin' remote to publish to"
  [ -z "$dirty" ] || die "refusing to publish from a dirty tree: commit or stash first"
  [[ "$version" =~ $VERSION_RE ]] || die "invalid release version: $version"
  fetch_master
  git merge-base --is-ancestor HEAD origin/master || die "refusing to publish a revision outside origin/master"
  if git show-ref --verify --quiet "refs/tags/v$version"; then
    [ "$(git rev-parse "v$version^{commit}")" = "$(git rev-parse HEAD)" ] ||
      die "tag v$version already points to a different commit"
  fi
  [ -n "$FROM" ] || [ -f keystore.properties ] || die "no keystore.properties: run tools/release.sh --build once to create the key, and back it up"
  notes_ready "$version"
  # A release of this very commit only gets the files a failed build left out.
  if gh release view "v$version" >/dev/null 2>&1; then
    [ "$(git rev-parse -q --verify "v$version^{commit}")" = "$(git rev-parse HEAD)" ] ||
      die "a release v$version already exists. move to a new version first: tools/bump-version.sh <x.y.z>"
    existing=1
  fi
fi

out="${FROM:-build/release-$version}"
IFS=, read -ra abis <<< "$ABI"
apks=()
for abi in "${abis[@]}"; do apks+=("nori-music-$version-$abi.apk"); done
apks_built() {
  local apk
  for apk in "${apks[@]}"; do [ -f "$out/$apk" ] || return 1; done
}
ipa=""
if [ "$IPOD" = 1 ]; then ipa="nori-ipod-$version.ipa"; fi
HOST_PLATFORMS="macos-aarch64 macos-x86_64 linux-aarch64 linux-x86_64"
if [ -z "$FROM" ]; then
if [ "$HOSTS" = 1 ]; then
  "$tooling/tools/host-release.sh" --preflight ${HOST_FLAGS[@]+"${HOST_FLAGS[@]}"}
  HOST_FLAGS+=(--allow-untested-macos)
fi
# --- signing key ----------------------------------------------------------------
# Every build before 0.3.2 was signed with this machine's Android debug key, and a phone only updates
# in place from the same key. So the first run adopts that key as the release key - a copy, kept
# here - and nothing installed has to be removed. Only a machine without one gets a fresh key.
if [ ! -f keystore.properties ]; then
  debug_ks="$HOME/.android/debug.keystore"
  if [ -f "$debug_ks" ]; then
    cp "$debug_ks" nori-release.jks
    cat > keystore.properties <<PROPS
storeFile=nori-release.jks
storePassword=android
keyAlias=androiddebugkey
keyPassword=android
PROPS
    echo "adopted this machine's debug key as nori-release.jks, so installed builds update in place."
  else
    KEYTOOL=$(command -v keytool || ls "${JAVA_HOME:-/usr/lib/jvm/default}"/bin/keytool 2>/dev/null | head -1)
    [ -n "$KEYTOOL" ] || die "keytool not found; set JAVA_HOME"
    PASS=$(head -c 24 /dev/urandom | base64 | tr -d '/+=')
    "$KEYTOOL" -genkeypair -keystore nori-release.jks -alias nori -keyalg RSA -keysize 4096 \
      -validity 10000 -storepass "$PASS" -keypass "$PASS" -dname "CN=Nori" >/dev/null 2>&1
    cat > keystore.properties <<PROPS
storeFile=nori-release.jks
storePassword=$PASS
keyAlias=nori
keyPassword=$PASS
PROPS
    echo "created a new key, nori-release.jks."
  fi
  chmod 600 keystore.properties nori-release.jks
  echo "keystore.properties + nori-release.jks are gitignored. BACK THEM UP: without them no phone can update to a later release."
fi

# What a run built and tested for this commit stays: the next run does only what is missing.
built_for="$(git rev-parse HEAD 2>/dev/null || echo unknown)$dirty"
if [ -n "$dirty" ] || [ "$(cat "$out/.commit" 2>/dev/null)" != "$built_for" ]; then
  rm -rf "$out"
  mkdir -p "$out"
  echo "$built_for" > "$out/.commit"
fi

# The steps run in lanes side by side, each lane one step after another: the tests and then the APK
# (this checkout's target directory); the Mac packages (a target directory of their own, so neither waits
# for the other's lock); the iPod app and the Linux packages (Docker). Shipping builds spend most of their
# time in fat LTO on one core, so the lanes share the machine instead of waiting in a row. Each step's
# output goes to $out/logs/<step>.log; what failed is said when every lane is done. Steps chain with &&:
# a function run as a condition does not stop at a failing command.
logs="$out/logs"
mkdir -p "$logs"
step() {
  local step=$1 began=$SECONDS
  shift
  echo "==> $step"
  if "$@" > "$logs/$step.log" 2>&1; then
    echo "==> $step done in $(( (SECONDS - began) / 60 ))m $(( (SECONDS - began) % 60 ))s"
  else
    echo "==> $step failed after $(( (SECONDS - began) / 60 ))m $(( (SECONDS - began) % 60 ))s: $logs/$step.log" >&2
    return 1
  fi
}
run_tests() {
  tools/check.sh rust --workspace --cargo-quiet --status-level fail && tools/check.sh rust-doc -q --workspace
}
build_apk() {
  local abi
  for abi in "${abis[@]}"; do
    [ -f "$out/nori-music-$version-$abi.apk" ] && continue
    ./gradlew :app:assembleRelease -PrustTargets="$abi" ${JNI_LIBS[@]+"${JNI_LIBS[@]}"} -q && cp android/app/build/outputs/apk/release/app-release.apk "$out/nori-music-$version-$abi.apk" || return 1
  done
}
build_ipod() {
  ./tools/ipod.sh build && cp "build/ios/$ipa" "$out/$ipa"
}
# Each desktop platform on its own: one that fails is left out of this release, and a run again adds it.
build_hosts() {
  local target
  for target in "$@"; do
    [ "$HOSTS" = 1 ] && [ ! -f "$out/hosts/$target/.built" ] || continue
    rm -rf "$out/hosts/$target"
    if step "$target" "$tooling/tools/host-release.sh" --workspace "$PWD" --output "$out/hosts" --platform "$target" ${HOST_FLAGS[@]+"${HOST_FLAGS[@]}"}; then
      touch "$out/hosts/$target/.built"
    else
      rm -rf "$out/hosts/$target"
      echo "==> this release goes without the $target packages; run again to add them" >&2
    fi
  done
}
lane_android() {
  if [ "$RUN_TESTS" = 1 ] && [ ! -f "$out/.tested" ]; then
    step tests run_tests && touch "$out/.tested"
  fi
  apks_built || step apk build_apk || true
}
lane_mac() {
  CARGO_TARGET_DIR="$PWD/target/hosts" build_hosts macos-aarch64 macos-x86_64
}
lane_docker() {
  if [ "$IPOD" = 1 ] && [ ! -f "$out/$ipa" ]; then step ipod build_ipod || true; fi
  build_hosts linux-aarch64 linux-x86_64
}
lane_android &
android=$!
lane_mac &
mac=$!
lane_docker &
docker=$!
wait $android $mac $docker || true
if [ "$RUN_TESTS" = 1 ] && [ ! -f "$out/.tested" ]; then die "the tests failed: $logs/tests.log"; fi
fi

apks_built || die "missing release APKs in $out: ${apks[*]}"
[ -z "$ipa" ] || [ -f "$out/$ipa" ] || die "missing iPod IPA: $out/$ipa (tools/ipod.sh build, needs Docker; --no-ipod releases the APK alone)"
hosts_missing=""
if [ "$HOSTS" = 1 ]; then
  for target in $HOST_PLATFORMS; do
    [ -n "$(find "$out" -type f -name "SHA256SUMS-$target" -print -quit)" ] || hosts_missing="$hosts_missing $target"
  done
  [ -z "$hosts_missing" ] || echo "missing desktop/CLI packages for:$hosts_missing" >&2
fi
python3 "$tooling/tools/host-release/check.py" "$out" --checksums-only

# --- what is in the directory ---------------------------------------------------
apksigner=$(python3 - "${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}" <<'PYSDK'
from pathlib import Path
import re, sys
paths = list(Path(sys.argv[1]).glob("build-tools/*/apksigner"))
print(max(paths, key=lambda p: tuple(map(int, re.findall(r"\d+", p.parent.name)))) if paths else "")
PYSDK
)
signer() {
  [ -x "${apksigner:-}" ] || { echo "unknown (apksigner not found)"; return; }
  "$apksigner" verify --print-certs "$1" 2>/dev/null |
    sed -n 's/.*certificate SHA-256 digest: \(.*\)/\1/p' | head -1
}


# Only the merged revision knows the hash that belongs next to the tag.
recipe=""
if [ "$PUBLISH" = 1 ] && ! is_beta "$version"; then
  recipe="nori-flatpak-source-$version.zip"
  python3 "$tooling/tools/flatpak.py" --release-archive "v$version" "$(git rev-parse HEAD)" "$out/$recipe"
fi

{
  for apk in "${apks[@]}"; do echo "$(checksum "$out/$apk")  $apk"; done
  if [ -n "$ipa" ]; then echo "$(checksum "$out/$ipa")  $ipa"; fi
  if [ -n "$recipe" ]; then echo "$(checksum "$out/$recipe")  $recipe"; fi
} > "$out/SHA256SUMS"

{
  echo "nori $version"
  echo "commit $commit$dirty"
  echo "built $(date -u '+%Y-%m-%d %H:%M UTC')"
  echo "minSdk 26 (Android 8.0)"
  echo
  for abi in "${abis[@]}"; do
    f="$out/nori-music-$version-$abi.apk"
    echo "${f##*/}"
    echo "  carries $abi"
    echo "  $(du -h "$f" | cut -f1)  ·  sha256 $(checksum "$f" | cut -c1-16)…"
    echo "  signing certificate SHA-256: $(signer "$f")"
  done
  if [ -n "$ipa" ]; then
    echo
    echo "$ipa"
    echo "  iOS 12.2 and later, arm64; fake-signed (AppSync)"
    echo "  $(du -h "$out/$ipa" | cut -f1)  ·  sha256 $(checksum "$out/$ipa" | cut -c1-16)…"
  fi
} > "$out/RELEASE.txt"

echo
cat "$out/RELEASE.txt"
echo
echo "everything to upload is in $out/"

if [ "$PUBLISH" != 1 ]; then
  echo
  echo "to release it:  tools/release.sh"
  exit 0
fi

# --- publish --------------------------------------------------------------------
notes=$(mktemp)
trap 'rm -f "$notes"' EXIT
if is_beta "$version"; then
  ./tools/changelog.py --beta "$version" > "$notes"
else
  ./tools/changelog.py --notes "$version" > "$notes"
fi

if git rev-parse "v$version" >/dev/null 2>&1; then
  echo "==> tag v$version already exists, reusing it"
else
  echo "==> tagging v$version"
  git tag -a "v$version" -m "nori $version"
fi
git push origin "refs/tags/v$version"

host_assets=()
if [ -n "$recipe" ]; then host_assets+=("$out/$recipe"); fi
while IFS= read -r asset; do host_assets+=("$asset"); done < <(find "$out" -type f \( -name 'nori-desktop-*' -o -name 'nori-desktop_*' -o -name 'nori-cli-*' -o -name 'nori-cli_*' -o -name 'SHA256SUMS-macos-*' -o -name 'SHA256SUMS-linux-*' -o -name 'SHA256SUMS-windows-*' \))
if [ "$existing" = 1 ]; then
  echo "==> adding the files to the release"
  gh release upload "v$version" "${apks[@]/#/$out/}" ${ipa:+"$out/$ipa"} "$out/SHA256SUMS" ${host_assets[@]+"${host_assets[@]}"} --clobber
else
  echo "==> creating the release${DRAFT:+ (draft)}"
  flags=()
  if [ -n "$DRAFT" ]; then flags+=("$DRAFT"); fi
  if is_beta "$version"; then flags+=(--prerelease); fi
  gh release create "v$version" "${apks[@]/#/$out/}" ${ipa:+"$out/$ipa"} "$out/SHA256SUMS" ${host_assets[@]+"${host_assets[@]}"} \
    --title "nori $version" --notes-file "$notes" ${flags[@]+"${flags[@]}"}
fi

echo
echo "done: $(gh release view "v$version" --json url --jq .url 2>/dev/null || echo "v$version")"
if [ -n "$DRAFT" ] && [ "$existing" = 0 ]; then
  echo "it is a draft - nothing is public until you press publish."
fi
[ -z "$hosts_missing" ] || echo "left out:$hosts_missing. run the same command again to add them."
