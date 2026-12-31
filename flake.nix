{
  description = "nori music: desktop and terminal clients for Navidrome, Subsonic, YouTube Music, SoundCloud and local files";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # Rust's Android standard libraries for the android shell: nixpkgs' rustc has only its host's.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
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
          # The shell's settings, its Rust from `rust` (cargo, rustc, clippy and rustfmt).
          shell =
            rust: extra:
            pkgs.mkShell (
              {
                nativeBuildInputs =
                  rust
                  ++ (with pkgs; [
                    clang
                    ffmpeg
                    pkg-config
                    sccache
                    # web/build.sh: lld links Rust's wasm32, wasm-bindgen-cli at the version in Cargo.lock.
                    binaryen
                    brotli
                    lld
                    nodejs
                    wasm-bindgen-cli_0_2_130
                  ])
                  ++ lib.optionals stdenv.hostPlatform.isx86_64 [
                    pkgs.nasm
                  ]
                  ++ lib.optionals stdenv.hostPlatform.isLinux [
                    pkgs.xdg-utils
                  ]
                  ++ (extra.nativeBuildInputs or [ ]);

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
              }
              // removeAttrs extra [ "nativeBuildInputs" ]
            );

          # The Android SDK and NDK are unfree: only the android shell accepts their license.
          pkgsAndroid = import nixpkgs {
            inherit system;
            overlays = [ rust-overlay.overlays.default ];
            config = {
              allowUnfree = true;
              android_sdk.accept_license = true;
            };
          };
          # As CI pins them (.github/actions/android-toolchain): the app's compileSdk, the NDK, and the build
          # tools AGP asks for. With the emulator and the image of tools/test-avd.sh (Android 36's plain AOSP),
          # which its sdkmanager can't add to the store.
          ndkVersion = "28.2.13676358";
          android = pkgsAndroid.androidenv.composeAndroidPackages {
            platformVersions = [
              "36"
              "37.2"
            ];
            buildToolsVersions = [ "36.0.0" ];
            includeNDK = true;
            ndkVersions = [ ndkVersion ];
            includeEmulator = true;
            includeSystemImages = true;
            systemImageTypes = [ "default" ];
            abiVersions = [ (if pkgs.stdenv.hostPlatform.isAarch64 then "arm64-v8a" else "x86_64") ];
          };
          sdk = "${android.androidsdk}/libexec/android-sdk";
          # nixpkgs' Rust release, with the Android targets' standard libraries, and the web client's as the
          # default shell's Rust has it.
          androidRust = pkgsAndroid.rust-bin.stable.${pkgs.rustc.version}.default.override {
            targets = [
              "aarch64-linux-android"
              "armv7-linux-androideabi"
              "x86_64-linux-android"
              "wasm32-unknown-unknown"
            ];
          };
        in
        {
          default = shell (with pkgs; [
            cargo
            clippy
            rustc
            rustfmt
          ]) { };
        }
        # `nix develop .#android`: the default shell with what Gradle builds the app with. The NDK has no Linux
        # arm64 host.
        // lib.optionalAttrs (system != "aarch64-linux") {
          android = shell [ androidRust ] {
            nativeBuildInputs = [
              pkgs.cargo-ndk
              pkgs.jdk21
              android.androidsdk
              # Shows a headless emulator (tools/emulator.sh) or a phone in a window.
              pkgs.scrcpy
            ];
            ANDROID_HOME = sdk;
            ANDROID_SDK_ROOT = sdk;
            ANDROID_NDK_HOME = "${sdk}/ndk/${ndkVersion}";
            ANDROID_NDK_ROOT = "${sdk}/ndk/${ndkVersion}";
            JAVA_HOME = pkgs.jdk21.home;
            # The aapt2 Gradle fetches is linked for a usual Linux, which NixOS is not: the SDK's, patched.
            GRADLE_OPTS = "-Dorg.gradle.project.android.aapt2FromMavenOverride=${sdk}/build-tools/36.0.0/aapt2";
          };
        }
      );

      checks = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          withDeps = pkgs.callPackage ./packaging/nix/check-deps.nix { };
          # Like tools/sccache.sh, parallelize only the generated Slint crate.
          # The sandbox gets its thread budget from Nix.
          uiCompiler = pkgs.writeShellScript "nori-check-rustc" ''
            case " $* " in
              *" --crate-name nori_desktop_ui "*)
                export RUSTC_BOOTSTRAP=nori_desktop_ui
                set -- "$@" -Zthreads="$NIX_BUILD_CORES"
                ;;
            esac
            exec "$@"
          '';
        in
        {
          # Check the package and its installed commands without optimizing the binaries.
          nori-cli = withDeps (self.packages.${system}.nori-cli.overrideAttrs (old: {
            env = old.env // { CARGO_PROFILE_RELEASE_OPT_LEVEL = "0"; };
          }));
          nori-desktop = (withDeps (self.packages.${system}.nori-desktop.overrideAttrs (old: {
            env = old.env // { CARGO_PROFILE_RELEASE_OPT_LEVEL = "0"; };
            # Slint compiles the interface during the build. Optimize its compiler
            # without also optimizing every build script and procedural macro.
            cargoBuildFlags = old.cargoBuildFlags ++ [
              "--config=profile.release.package.i-slint-compiler.opt-level=2"
              "--config=profile.release.package.slint-build.opt-level=2"
            ];
          }))).overrideAttrs (old: {
            # Apply after withDeps so the archive and the shipping package stay unchanged.
            env = old.env // { RUSTC_WRAPPER = uiCompiler; };
          });
      });

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-tree);
    };
}
