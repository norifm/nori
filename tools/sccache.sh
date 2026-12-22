#!/usr/bin/env bash
# Cargo's rustc wrapper: compile through sccache where it is installed. Named after it, since the cc crate
# caches C and C++ only behind a wrapper called sccache. Debian's sh would lose CARGO_BIN_EXE_nori-cli, whose
# name is no shell variable's.
#
# The generated desktop interface (crates/desktop-ui) is 780k lines in one crate, and rustc checks types and
# borrows on one core unless told otherwise. The flag is unstable, so only this crate's compiler gets it.
# It takes up to 9 GB, so the builds of two worktrees take turns.
turn=
case " $* " in
  *" --crate-name nori_desktop_ui "*)
    export RUSTC_BOOTSTRAP=1
    turn="${TMPDIR:-/tmp}/nori-desktop-ui-$(id -u)-${1##*/}.lock"
    set -- "$@" -Zthreads=0
    ;;
esac
# Cargo sets this for the crates its command line names, and sccache would keep a copy for each selection
# that builds a crate. Only Clippy reads it.
case "$1" in *clippy-driver*) ;; *) unset CARGO_PRIMARY_PACKAGE ;; esac
if command -v sccache >/dev/null; then set -- sccache "$@"; fi
if [ -n "$turn" ]; then
  # The Mac's and the BSDs' command, then Linux's. Neither passes the lock on to an sccache server it starts.
  if command -v lockf >/dev/null; then set -- lockf -k "$turn" "$@"
  elif command -v flock >/dev/null; then set -- flock -o "$turn" "$@"; fi
fi
exec "$@"
