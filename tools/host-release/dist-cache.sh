#!/usr/bin/env bash
# Pack or unpack a lean Cargo dist target cache for CI release and nightly builds.
# Keeps compiled third-party and workspace rlibs (with mtimes via ci-mtime.py and stale-unit
# sweeping via ci-sweep.py). Only the Flatpak source check also caches client executables.
#
#   tools/host-release/dist-cache.sh restore
#   tools/host-release/dist-cache.sh save
set -euo pipefail

tools="$(cd "$(dirname "$0")/.." && pwd)"
directory="$RUNNER_TEMP/nori-dist"
archive="$directory/target.tar.zst"
mtimes="$directory/state.json"

case "${1:-}" in
  restore)
    # Never leave half an archive in Cargo's build directory. Treat a missing or
    # expired artifact like a cold build, including the first run for a new target.
    restored=false
    if [[ -f "$archive" && -f "$mtimes" && ! -e target ]]; then
      if zstd -q -dc --long=31 "$archive" | tar -xf - -C "$directory" && [[ -d "$directory/target" ]]; then
        mv "$directory/target" target
        python3 "$tools/ci-mtime.py" restore "$mtimes"
        restored=true
      else
        echo "::warning::Could not unpack release dependencies. Building from scratch."
      fi
    fi
    rm -rf "$directory"
    python3 "$tools/ci-sweep.py" mark
    touch "$RUNNER_TEMP/nori-dist-restored"
    if [[ -n ${NORI_DIST_KEY:-} ]]; then
      echo "restored=$restored" >> "$GITHUB_OUTPUT"
      # Only the workflow's own master checkout may seed other builds. A nightly from
      # earlier today is a useful starting point, but shouldn't prevent a refresh.
      if [[ $GITHUB_REF == refs/heads/master && $(git rev-parse HEAD) == "$GITHUB_SHA" &&
            ( $restored == false || ${MATCHED_KEY:-} != "$NORI_DIST_KEY".* ) ]]; then
        echo 'save=true' >> "$GITHUB_OUTPUT"
      fi
    fi
    ;;
  save)
    if [[ ! -d target ]]; then
      echo "No target directory to cache."
      exit 0
    fi
    # Release jobs always relink. In the Flatpak source check Cargo can reuse an unchanged client
    # when only the GTK helper or packaging changed, saving a full round of link-time optimization.
    if [[ ${NORI_FLATPAK_CACHE:-} != 1 ]]; then
      rm -rf target/{,*/}dist/build/nori-{desktop,cli,gtk,android,ios}
      find target -type f \( -name 'nori-desktop' -o -name 'nori-cli' -o -name 'nori-gtk' -o -name 'nori-desktop.exe' -o -name 'nori-cli.exe' -o -name '*.pdb' -o -name 'libnorimusic.so' -o -name 'libnori_ios.a' \) -delete
    fi
    # A link alone changes the client's fingerprint, but adds nothing to the next build's archive.
    if [[ -z $(find target -path '*fingerprint/*' -newer "$RUNNER_TEMP/nori-dist-restored" -print -quit) ]]; then
      echo "No reusable units changed. Leaving the dist cache unchanged."
      exit 0
    fi
    find target -mindepth 2 -maxdepth 3 -type d \( -name incremental -o -name examples -o -name '*.dSYM' \) -prune -exec rm -rf {} +
    rm -rf target/doc target/nextest target/cargo-timings target/tmp target/plugin-fixture/out target/test-fixtures
    # Intermediate C/C++ object files left beside static libraries by build scripts are never read after archiving.
    find target -path '*/build/*/out/*' -type f -name '*.o' -delete
    python3 "$tools/ci-sweep.py" sweep
    mkdir -p "$directory"
    order=
    if [[ $(tar --version) == *"GNU tar"* ]]; then order=--sort=name; fi
    tar ${order:+"$order"} --format=pax --exclude='*.d' --exclude='*.pdb' -cf - target |
      zstd -q -T4 --long=31 -9 -o "$archive"
    python3 "$tools/ci-mtime.py" save "$mtimes"
    echo "dist-cache archive size: $(wc -c < "$archive") bytes ($(du -h "$archive" | cut -f1))"
    ;;
  *)
    echo "usage: $0 restore|save" >&2
    exit 2
    ;;
esac
