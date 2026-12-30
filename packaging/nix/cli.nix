{
  lib,
  stdenv,
  rustPlatform,
  pkg-config,
  makeWrapper,
  wrapGAppsHook3,
  alsa-lib,
  dbus,
  glib,
  glib-networking,
  gtk3,
  libpulseaudio,
  libsoup_3,
  libx11,
  sqlite,
  webkitgtk_4_1,
  xdg-utils,
  withSignInWindow ? true,
  withSupport ? true,
  supportUrl ? null,
  stripeKey ? null,
}:
let
  client = "nori-cli";
  common = import ./common.nix { inherit lib client; };
  effectiveSupportUrl = if supportUrl != null then supportUrl else common.defaultSupportUrl;
  effectiveStripeKey = if stripeKey != null then stripeKey else common.defaultStripeKey;
in
rustPlatform.buildRustPackage {
  pname = client;
  inherit (common) version src cargoLock;

  cargoBuildFlags = [
    "--package"
    client
  ]
  ++ lib.optionals (stdenv.hostPlatform.isLinux && withSignInWindow) [
    "--package"
    "nori-gtk"
  ];
  buildNoDefaultFeatures = !withSignInWindow;

  nativeBuildInputs = [
    pkg-config
  ]
  ++ lib.optionals (stdenv.hostPlatform.isLinux && withSignInWindow) [
    wrapGAppsHook3
  ]
  ++ lib.optionals (stdenv.hostPlatform.isLinux && !withSignInWindow) [
    makeWrapper
  ];

  buildInputs = [
    sqlite
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux (
    [
      alsa-lib
    ]
    ++ lib.optionals withSignInWindow [
      dbus
      glib
      glib-networking
      gtk3
      libsoup_3
      libx11
      webkitgtk_4_1
    ]
  );

  env = {
    RUSTC_WRAPPER = "";
    CARGO_INCREMENTAL = "0";
  }
  // lib.optionalAttrs withSupport {
    NORI_SUPPORT_URL = effectiveSupportUrl;
    NORI_STRIPE_KEY = effectiveStripeKey;
  };

  # Workspace tests build crates/plugins/fixture for wasm32-wasip2.
  doCheck = false;

  postInstall = ''
    install -Dm644 LICENSE "$out/share/licenses/nori-cli/LICENSE"
  '';

  preFixup = lib.optionalString (stdenv.hostPlatform.isLinux && withSignInWindow) ''
    gappsWrapperArgs+=(
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ libpulseaudio ]}
      --prefix PATH : ${lib.makeBinPath [ xdg-utils ]}
    )
  '';

  postFixup = lib.optionalString (stdenv.hostPlatform.isLinux && !withSignInWindow) ''
    wrapProgram "$out/bin/nori-cli" \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ libpulseaudio ]} \
      --prefix PATH : ${lib.makeBinPath [ xdg-utils ]}
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    output="$("$out/bin/nori-cli" --help 2>&1 || true)"
    grep -q "usage: nori-cli" <<< "$output"
    runHook postInstallCheck
  '';

  meta = common.meta // {
    description = "Terminal music player for Navidrome, Subsonic, YouTube Music, SoundCloud and local files";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
    mainProgram = "nori-cli";
  };
}
