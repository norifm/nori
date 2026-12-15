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
          # SCCACHE_ALLOW_INCREMENTAL=cache (.cargo/config.toml) needs 0.20.1 or later; without it every worktree
          # compiles the workspace crates again. nixpkgs has 0.19.
          sccache = pkgs.sccache.overrideAttrs (old: rec {
            version = "0.21.0";
            src = pkgs.fetchFromGitHub {
              owner = "mozilla";
              repo = "sccache";
              tag = "v${version}";
              hash = "sha256-WkR7oVSVpr2RAiRULr0EEHZwb4zuZEvNVJthgxThmoI=";
            };
            cargoDeps = pkgs.rustPlatform.fetchCargoVendor {
              inherit src;
              hash = "sha256-sFEYobNmhdfTQt+uXHQQx4RnQmmc0nB2bJToqauV1es=";
            };
            # Its aws-lc-sys links the system AWS-LC under nixpkgs' cargo hook.
            buildInputs = old.buildInputs ++ [ pkgs.aws-lc ];
          });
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

            # Host links with lld, as rustup's Rust does on Linux; nixpkgs' rustc links with GNU ld, three times slower
            # for nori-desktop.
            NIX_CFLAGS_LINK = lib.optionalString stdenv.hostPlatform.isLinux "-fuse-ld=lld";

            # The libraries nori-desktop and its tests load. The unwrapped lld above records no runpath for them, so
            # without these `cargo run` fails to find webkitgtk.
            LD_LIBRARY_PATH = lib.optionalString stdenv.hostPlatform.isLinux (
              lib.makeLibraryPath (
                linuxRuntimeLibs
                ++ (with pkgs; [
                  cairo
                  dbus
                  gdk-pixbuf
                  glib
                  gtk3
                  libsoup_3
                  stdenv.cc.cc.lib
                  webkitgtk_4_1
                ])
              )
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
