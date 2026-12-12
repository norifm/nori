{
  description = "nori music: desktop and terminal clients for Navidrome, Subsonic, YouTube Music, SoundCloud and local files";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          nori-desktop = pkgs.callPackage ./packaging/nix/desktop.nix { };
          nori-cli = pkgs.callPackage ./packaging/nix/cli.nix { };
        in
        {
          inherit nori-desktop nori-cli;
          nori = nori-desktop;
          default = nori-desktop;
        }
      );

      apps = forAllSystems (system: {
        default = self.apps.${system}.nori-desktop;
        nori = self.apps.${system}.nori-desktop;
        nori-desktop = {
          type = "app";
          program = "${self.packages.${system}.nori-desktop}/bin/nori-desktop";
          meta.description = self.packages.${system}.nori-desktop.meta.description;
        };
        nori-cli = {
          type = "app";
          program = "${self.packages.${system}.nori-cli}/bin/nori-cli";
          meta.description = self.packages.${system}.nori-cli.meta.description;
        };
      });

      overlays.default = final: _prev: {
        nori-desktop = final.callPackage ./packaging/nix/desktop.nix { };
        nori-cli = final.callPackage ./packaging/nix/cli.nix { };
        nori = final.nori-desktop;
      };

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          inherit (pkgs) lib stdenv;
          linuxRuntimeLibs = with pkgs; [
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
        {
          default = pkgs.mkShell {
            nativeBuildInputs =
              with pkgs;
              [
                cargo
                clang
                clippy
                ffmpeg
                pkg-config
                rustc
                rustfmt
                sccache
                # web/build.sh: lld links Rust's wasm32, wasm-bindgen-cli at the version in Cargo.lock.
                binaryen
                brotli
                lld
                nodejs
                wasm-bindgen-cli_0_2_130
              ]
              ++ lib.optionals stdenv.hostPlatform.isx86_64 [
                nasm
              ]
              ++ lib.optionals stdenv.hostPlatform.isLinux [
                xdg-utils
              ];

            buildInputs = lib.optionals stdenv.hostPlatform.isLinux (
              linuxRuntimeLibs
              ++ (with pkgs; [
                dbus
                glib
                glib-networking
                gtk3
                libsoup_3
                webkitgtk_4_1
              ])
            );

            # SQLite's C for the web client: the wrapped clang adds the host's flags, so the plain one.
            CC_wasm32_unknown_unknown = "${pkgs.llvmPackages.clang-unwrapped}/bin/clang";
            AR_wasm32_unknown_unknown = "${pkgs.llvmPackages.llvm}/bin/llvm-ar";

            LD_LIBRARY_PATH = lib.optionalString stdenv.hostPlatform.isLinux (
              lib.makeLibraryPath linuxRuntimeLibs
            );
            GIO_EXTRA_MODULES = lib.optionalString stdenv.hostPlatform.isLinux (
              "${pkgs.glib-networking}/lib/gio/modules"
            );
          };
        }
      );

      checks = forAllSystems (system: {
        inherit (self.packages.${system}) nori-desktop nori-cli;
      });

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-tree);
    };
}
