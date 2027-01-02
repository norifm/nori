{
  lib,
  clangStdenv,
  rustPlatform,
  fetchCrate,
  fetchFromGitHub,
  gn,
  ninja,
  pkg-config,
  python3,
  expat,
  fontconfig,
  freetype,
  harfbuzz,
  icu,
  libjpeg,
  libpng,
  zlib,
}:
let
  pins = lib.importJSON ./sources.json;
  sources = lib.mapAttrs (_: fetchFromGitHub) pins.skia.sources;
  systemLibraries = [
    expat
    fontconfig
    freetype
    harfbuzz
    icu
    libjpeg
    libpng
    zlib
  ];
in
# Let the published crate drive GN and bindgen with its own Cargo.lock, independent of Nori.
rustPlatform.buildRustPackage.override { stdenv = clangStdenv; } {
  pname = "skia-bindings";
  inherit (pins.skia) version cargoHash;

  src = fetchCrate {
    pname = "skia-bindings";
    inherit (pins.skia) version;
    hash = pins.skia.crateHash;
    unpack = false;
  };

  nativeBuildInputs = [
    pkg-config
    python3
    rustPlatform.bindgenHook
  ];
  buildInputs = systemLibraries;
  passthru = { inherit systemLibraries; };

  # Match the Linux renderer. The default PDF feature includes JPEG decoding and encoding.
  buildFeatures = [
    "ganesh"
    "gl"
    "vulkan"
  ];

  env = {
    SKIA_GN_COMMAND = "${gn}/bin/gn";
    SKIA_NINJA_COMMAND = "${ninja}/bin/ninja";
    SKIA_USE_SYSTEM_LIBRARIES = "1";
    NIX_CFLAGS_COMPILE = "-I${lib.getDev freetype}/include/freetype2";
  };

  # SKIA_SOURCE_DIR selects the offline build. Only these two DEPS are needed
  # alongside the system libraries.
  preBuild = ''
    export SKIA_SOURCE_DIR="$NIX_BUILD_TOP/skia"
    cp -R ${sources.skia} "$SKIA_SOURCE_DIR"
    chmod u+w "$SKIA_SOURCE_DIR/third_party"
    externals="$SKIA_SOURCE_DIR/third_party/externals"
    mkdir -p "$externals"
    cp -R ${sources.vulkanmemoryallocator} "$externals/vulkanmemoryallocator"
    cp -R ${sources.wuffs} "$externals/wuffs"
  '';

  # Package the native libraries and generated Rust bindings in skia-bindings'
  # local cache format. A different target or feature set requests a different key.
  installPhase = ''
    runHook preInstall
    mkdir -p "$out" skia-binaries
    cp target/*/release/build/skia-bindings{-*,/*}/out/skia/{libskia.a,libskia-bindings.a,bindings.rs} skia-binaries/
    rev=$(python3 -c 'import json; print(json.load(open(".cargo_vcs_info.json"))["git"]["sha1"][:20])')
    key="$rev-${clangStdenv.hostPlatform.rust.rustcTarget}-ganesh-gl-jpegd-jpege-pdf-vulkan"
    tar --sort=name --mtime=@1 --owner=0 --group=0 -cf - skia-binaries | gzip -n -1 > "$out/skia-binaries-$key.tar.gz"
    runHook postInstall
  '';

  meta.platforms = [
    "x86_64-linux"
    "aarch64-linux"
  ];
}
