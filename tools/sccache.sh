#!/bin/sh
# Cargo's rustc wrapper (.cargo/config.toml): sccache with every worktree's root in SCCACHE_BASEDIRS, which
# the server reads when it starts, so any compile that starts it (queued, rust-analyzer's, a plain cargo
# run) gives it the same list. Its name stays "sccache": that is how cc-rs knows to send C compiles through
# it too. Runs once per compile; "$@" is the compiler and its arguments.

command -v sccache >/dev/null 2>&1 || exec "$@"

# tools/with-resource.py rewrites the list beside its locks on each queued build; git runs only without one.
directory=${TMPDIR:-${TEMP:-${TMP:-/tmp}}}/nori-resources-$(id -u)
list=$directory/sccache-basedirs
if [ -f "$list" ]; then
    IFS= read -r roots <"$list"
else
    roots=$(git -C "$(dirname "$0")" worktree list --porcelain 2>/dev/null | sed -n 's|^worktree /|/|p' | paste -s -d : -)
    if [ -n "$roots" ]; then
        mkdir -m 700 "$directory" 2>/dev/null
        # Renamed into place: other compiles read it meanwhile.
        printf '%s\n' "$roots" 2>/dev/null >"$list.$$" && mv -f "$list.$$" "$list" 2>/dev/null
    fi
fi
[ -z "$roots" ] || export SCCACHE_BASEDIRS="$roots"
exec sccache "$@"
