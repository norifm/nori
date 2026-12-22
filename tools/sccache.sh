#!/bin/sh
# Cargo's rustc wrapper: compile through sccache where it is installed. Named after it, since the cc crate
# caches C and C++ only behind a wrapper called sccache.
#
# The generated desktop interface (crates/desktop-ui) is 780k lines in one crate, and rustc checks types and
# borrows on one core unless told otherwise. The flag is unstable, so only this crate's compiler gets it.
case " $* " in
  *" --crate-name nori_desktop_ui "*)
    export RUSTC_BOOTSTRAP=1
    set -- "$@" -Zthreads=0
    ;;
esac
# Cargo sets this for the crates its command line names, and sccache would keep a copy for each selection
# that builds a crate. Only Clippy reads it.
case "$1" in *clippy-driver*) ;; *) unset CARGO_PRIMARY_PACKAGE ;; esac
if command -v sccache >/dev/null; then exec sccache "$@"; fi
exec "$@"
