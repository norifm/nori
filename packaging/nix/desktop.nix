{
  lib,
  stdenv,
  callPackage,
  rustPlatform,
  fetchurl,
  linkFarm,
  pkg-config,
  nasm,
  wrapGAppsHook3,
  desktop-file-utils,
  alsa-lib,
  dbus,
  fontconfig,
  freetype,
  glib,
  glib-networking,
  gtk3,
  libGL,
  libpulseaudio,
  libsoup_3,
  libx11,
  libxcb,
  libxcursor,
  libxi,
  libxkbcommon,
  libxrandr,
  sqlite,
  vulkan-loader,
  wayland,
  webkitgtk_4_1,
  xdg-utils,
  withSupport ? true,
  supportUrl ? null,
  stripeKey ? null,
}:
let
  client = "nori-desktop";
  common = import ./common.nix { inherit lib client; };
  effectiveSupportUrl = if supportUrl != null then supportUrl else common.defaultSupportUrl;
  effectiveStripeKey = if stripeKey != null then stripeKey else common.defaultStripeKey;

  skia = callPackage ./skia.nix { };
  skiaEntry = common.sources.skia.darwinBinaries.${stdenv.hostPlatform.system};

  skiaTarball = fetchurl {
    url = "https://github.com/rust-skia/skia-binaries/releases/download/${common.sources.skia.version}/skia-binaries-${skiaEntry.key}.tar.gz";
    inherit (skiaEntry) hash;
  };

  # Naming the link with skia-bindings' expected key fails fast if a future
  # skia-safe upgrade or feature change alters the key.
  skiaBinariesDir = linkFarm "nori-skia-binaries" [
    {
      name = "skia-binaries-${skiaEntry.key}.tar.gz";
      path = skiaTarball;
    }
  ];

  runtimeLibs = [
    alsa-lib
    fontconfig
    freetype
    libGL
    libpulseaudio
    libx11
    libxcb
    libxcursor
    libxi
    libxkbcommon
    libxrandr
    vulkan-loader
    wayland
  ];
in
rustPlatform.buildRustPackage {
  pname = client;
  inherit (common) version src cargoLock;

  cargoBuildFlags = [
    "--package"
    client
  ]
  # The sign-in window and the file pickers.
  ++ lib.optionals stdenv.hostPlatform.isLinux [
    "--package"
    "nori-gtk"
  ];

  nativeBuildInputs = [
    pkg-config
  ]
  ++ lib.optionals stdenv.hostPlatform.isx86_64 [
    nasm
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux [
    wrapGAppsHook3
  ];

  buildInputs = [
    sqlite
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux [
    alsa-lib
    dbus
    glib
    glib-networking
    gtk3
    libGL
    libsoup_3
    libx11
    libxcb
    libxcursor
    libxi
    libxkbcommon
    libxrandr
    vulkan-loader
    wayland
    webkitgtk_4_1
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux skia.systemLibraries;

  passthru = lib.optionalAttrs stdenv.hostPlatform.isLinux { inherit skia; };

  env = {
    RUSTC_WRAPPER = "";
    CARGO_INCREMENTAL = "0";
  }
  // lib.optionalAttrs stdenv.hostPlatform.isLinux {
    SKIA_USE_SYSTEM_LIBRARIES = "1";
    SKIA_BINARIES_URL = "file://${skia}/skia-binaries-{key}.tar.gz";
  }
  // lib.optionalAttrs stdenv.hostPlatform.isDarwin {
    SKIA_BINARIES_URL = "file://${skiaBinariesDir}/skia-binaries-{key}.tar.gz";
  }
  // lib.optionalAttrs withSupport {
    NORI_SUPPORT_URL = effectiveSupportUrl;
    NORI_STRIPE_KEY = effectiveStripeKey;
  };

  # Workspace tests build crates/plugins/fixture for wasm32-wasip2.
  doCheck = false;

  postInstall = ''
    install -Dm644 LICENSE "$out/share/licenses/nori-desktop/LICENSE"
  ''
  # In a folder of the package's own: a profile holds the desktop and the terminal together. It is started by
  # the wrapped client, so it needs no wrapper.
  + lib.optionalString stdenv.hostPlatform.isLinux ''
    mkdir -p "$out/lib/nori-desktop"
    mv "$out/bin/nori-gtk" "$out/lib/nori-desktop/nori-gtk"
    install -Dm644 packaging/linux/fm.nori.nori.desktop \
      "$out/share/applications/fm.nori.nori.desktop"
    install -Dm644 packaging/linux/fm.nori.nori.metainfo.xml \
      "$out/share/metainfo/fm.nori.nori.metainfo.xml"
    install -Dm644 packaging/linux/fm.nori.nori.png \
      "$out/share/icons/hicolor/512x512/apps/fm.nori.nori.png"
  '';

  preFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
    gappsWrapperArgs+=(
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
      --prefix PATH : ${lib.makeBinPath [ xdg-utils ]}
    )
  '';

  doInstallCheck = true;
  nativeInstallCheckInputs = lib.optionals stdenv.hostPlatform.isLinux [
    desktop-file-utils
  ];
  installCheckPhase = ''
    runHook preInstallCheck
    output="$("$out/bin/nori-desktop" --help 2>&1 || true)"
    grep -q "usage: nori-desktop" <<< "$output"
  ''
  + lib.optionalString stdenv.hostPlatform.isLinux ''
    helper="$("$out/lib/nori-desktop/nori-gtk" --help 2>&1 || true)"
    grep -q "nori's own windows" <<< "$helper"
    desktop-file-validate "$out/share/applications/fm.nori.nori.desktop"
  ''
  + ''
    runHook postInstallCheck
  '';

  meta = common.meta // {
    description = "Desktop music player for Navidrome, Subsonic, YouTube Music, SoundCloud and local files";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
    ] ++ builtins.attrNames common.sources.skia.darwinBinaries;
    mainProgram = "nori-desktop";
  };
}
