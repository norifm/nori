#!/usr/bin/env bash
# Cargo's rustc wrapper: compile through sccache where it is installed. Named after it, since the cc crate
# caches C and C++ only behind a wrapper called sccache. Debian's sh would lose CARGO_BIN_EXE_nori-cli, whose
# name is no shell variable's.
#
# Changing worktrees should not change the metadata read by dependent crates.
# Leave debug paths, profiling and explicit path mappings alone.
shared=yes
case "${CARGO_PKG_NAME-} $* " in
  *" --remap-path-prefix"*|*" -Zremap-cwd-prefix"*|*" -C debuginfo="*|*"instrument-coverage"*) ;;
  rustversion" "*" -C strip=debuginfo "*|rustversion" "*" -C strip=symbols "*)
    # This proc macro compiles from the registry but includes a generated file
    # from this target. Its path otherwise invalidates Slint and WebRTC.
    if [[ ${OUT_DIR-} == /*/debug/build/* || ${OUT_DIR-} == /*/dist/build/* ]]; then
      set -- "$@" "--remap-path-prefix=$OUT_DIR=."
    fi
    ;;
  nori-beat-model" "*" -C strip=debuginfo "*)
    if [[ " $* " == *" --out-dir $PWD/target/"*"/debug/"* || " $* " == *" --out-dir $PWD/target/debug/"* ]]; then
      set -- "$@" "--remap-path-prefix=$PWD=."
    fi
    ;;
  nori-beat-model" "*" -C strip=symbols "*|nori-settings-derive" "*" -C strip=symbols "*)
    # These are built afresh for every empty target. Stable source paths make
    # their bytes identical, including the proc macro that all settings users load.
    if [[ " $* " == *" --out-dir $PWD/target/"*"/dist/"* || " $* " == *" --out-dir $PWD/target/dist/"* ]]; then
      set -- "$@" "--remap-path-prefix=$PWD=."
    fi
    ;;
  nori-*" -C strip=debuginfo "*)
    # A cloned incremental build needs both paths to match. Rustc hashes its working
    # directory into saved queries and its output directory into every codegen unit.
    args=("$@")
    output= incremental= name=
    for ((i = 1; i < $#; i++)); do
      case ${args[i-1]} in
        --crate-name) name=${args[i]} ;;
        --out-dir) output=${args[i]}; index=$i ;;
        -C) if [[ ${args[i]} == incremental=* ]]; then incremental=${args[i]#incremental=}; fi ;;
      esac
    done
    if [[ -n $incremental && ( $output == "$PWD"/target/debug/* || $output == "$PWD"/target/*/debug/* ) ]]; then
      args[index]=${output#"$PWD"/}
      export RUSTC_BOOTSTRAP=1
      set -- "${args[@]}" -Zremap-cwd-prefix=.
    fi
    # A fingerprint belongs to one target and feature set. Share its first
    # build, but don't cache another full library for every local edit.
    # The generated UI can reuse identical code when only its literals change.
    if [[ ${CI-} != true && -n $name && -n $output && -f $output/../fingerprint/dep-lib-$name ]]; then
      if [[ -n $incremental ]]; then
        for graph in "$incremental"/"$name"-*/s-*-final/dep-graph.bin; do
          if [[ -f $graph ]]; then shared=no; break; fi
        done
      elif [[ $name != nori_desktop_ui && $output == */debug/build/* ]]; then
        shared=no
      fi
    fi
    ;;
esac
# Check types and borrows in parallel on the longest compiles. The generated
# interface can take up to 9 GB, so the builds of two worktrees take turns.
turn=
case " $* " in
  *" --crate-name nori_desktop_ui "*)
    export RUSTC_BOOTSTRAP=1
    turn="${TMPDIR:-/tmp}/nori-desktop-ui-$(id -u)-${1##*/}.lock"
    set -- "$@" -Zthreads=0
    # Slint generates deeply nested types. Their full symbol names and archive index outweigh
    # the code. Keep readable names for release builds, profiling and user-written code.
    case " $* " in
      *" -C opt-level="*|*" -C debuginfo="*|*" -C instrument-coverage"*) ;;
      *" -C strip=debuginfo "*)
        # Repeated long names compress better than distinct hashes in the CI archive.
        if [[ ${CI:-} != true ]]; then set -- "$@" -Zunstable-options -Csymbol-mangling-version=hashed; fi
        ;;
    esac
    ;;
  *" --crate-name nori_desktop "*)
    # The client is built last, after the generated UI. No other crate can use the idle cores.
    case " $* " in
      *" -C opt-level="*|*" -C debuginfo="*|*"instrument-coverage"*) ;;
      *" --emit="*link*" -C strip=debuginfo "*)
        export RUSTC_BOOTSTRAP=1
        set -- "$@" -Zthreads=0
        # The Mac linker can omit debug information without a second pass over the whole app.
        if [[ ${OSTYPE-} == darwin* && ${CI-} != true && " $* " != *" --target "* ]]; then
          set -- "$@" -C strip=none -C link-arg=-Wl,-S
        fi
        ;;
    esac
    ;;
  *" --crate-name nori_player "*|*" --crate-name nori_mix "*|*" --crate-name nori_core "*|*" --crate-name nori_remote "*)
    case " $* " in
      *" -C opt-level=3 "*|*" -C debuginfo="*) ;;
      *" --emit="*link*" -C strip=debuginfo "*)
        export RUSTC_BOOTSTRAP=1
        set -- "$@" -Zthreads=0
        ;;
    esac
    ;;
  *" --crate-name syn "*)
    # UniFFI parses our source with syn 2. Keep that library optimized. The
    # separate host copy used by proc macros has no explicit lto=off and
    # costs about 11 extra CPU seconds to optimize on a cold desktop build.
    case " $* " in
      *" lto="*|*" -Clto"*|*"linker-plugin-lto"*|*" debuginfo="*|*"instrument-coverage"*) ;;
      *" --emit="*link*" -C opt-level=1 "*)
        if [[ ${CARGO_PKG_VERSION_MAJOR-} == 2 && " $* " == *" --out-dir "*/debug/*" -C strip=debuginfo "* ]]; then
          set -- "$@" -C opt-level=0
        fi
        ;;
    esac
    ;;
  *" --crate-name i_slint_compiler "*)
    # Cargo omits the dev profile's lto=off on build dependencies. Reoptimizing Slint's
    # compiler across codegen units cost 15 CPU seconds and saved under 0.2 s per UI edit.
    case " $* " in
      *" lto="*|*" -Clto"*|*"linker-plugin-lto"*|*" debuginfo="*) ;;
      *" -C opt-level=1 "*|*" -C opt-level=2 "*)
        export RUSTC_BOOTSTRAP=1
        set -- "$@" -C lto=off -Zthreads=0
        ;;
      *" -C opt-level="*) ;;
      *" -C strip=debuginfo "*)
        export RUSTC_BOOTSTRAP=1
        set -- "$@" -Zthreads=0
        ;;
    esac
    ;;
  *" --crate-type lib "*--emit=*link*" --out-dir "*/debug/*)
    # When a Wasmtime feature changes these two crates gate the rest of the plugin host.
    case "${CARGO_PKG_NAME-} $* " in
      *"opt-level="*|*"debuginfo="*|*"instrument-coverage"*) ;;
      cranelift-codegen" "*" -C strip=debuginfo "*|wasmtime" "*" -C strip=debuginfo "*)
        export RUSTC_BOOTSTRAP=1
        set -- "$@" -Zthreads=0
        ;;
    esac
    # Generic dependency symbols take space in both the archives and the
    # linked app. Keep Nori's names and honor explicit debugging options.
    case "${CI-}:${CARGO_PKG_NAME-} $* " in
      true:*|*:nori-*|*"opt-level="*|*"debuginfo="*|*"instrument-coverage"*|*"symbol-mangling-version"*) ;;
      *" -C strip=debuginfo "*)
        export RUSTC_BOOTSTRAP=1
        set -- "$@" -Zunstable-options -Csymbol-mangling-version=hashed
        ;;
    esac
    ;;
esac
# Cargo sets this for the crates its command line names, and sccache would keep a copy for each selection
# that builds a crate. Only Clippy reads it.
case "$1" in *clippy-driver*) ;; *) unset CARGO_PRIMARY_PACKAGE ;; esac
# Copying the model weights into the cache costs more than compiling them directly.
if [[ ${CARGO_PKG_NAME-} == nori-beat-model ]]; then exec "$@"; fi
if command -v sccache >/dev/null && [[ $shared == yes ]]; then set -- sccache "$@"; fi
if [ -n "$turn" ]; then
  # The Mac's and the BSDs' command, then Linux's. Neither passes the lock on to an sccache server it starts.
  if command -v lockf >/dev/null; then set -- lockf -k "$turn" "$@"
  elif command -v flock >/dev/null; then set -- flock -o "$turn" "$@"; fi
fi
exec "$@"
