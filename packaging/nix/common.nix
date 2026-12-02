{ lib }:
let
  cargoToml = builtins.fromTOML (builtins.readFile ../../Cargo.toml);
  sources = builtins.fromJSON (builtins.readFile ./sources.json);
in
{
  version = cargoToml.workspace.package.version;
  inherit sources;

  # Only what Cargo and the desktop/CLI crates read at build or install time.
  # Excludes .cargo/config.toml (which sets rustc-wrapper = "sccache") and unrelated clients.
  src = lib.fileset.toSource {
    root = ../..;
    fileset = lib.fileset.unions [
      ../../Cargo.toml
      ../../Cargo.lock
      ../../LICENSE
      ../../crates
      ../../vendor
      ../../wit
      ../../docs/brand/nori-macos.png
      ../../android/app/src/main/res/font/inter.ttf
      ../../android/app/src/main/res/font/literata.ttf
      ../../android/app/src/main/assets/licences
      ../../packaging/linux
    ];
  };

  cargoLock = {
    lockFile = ../../Cargo.lock;
    outputHashes = lib.mapAttrs (_: entry: entry.hash) sources.cargoGit;
  };

  defaultSupportUrl = "https://support.norifm.com";
  defaultStripeKey = "pk_live_51Uc5rd6Q64PVftNhhxLm37Rylox6756hhft9w1VGJhBYssnlVSHDM98TRRUvfOB8mAqxVwROsiEawIMdsjIXjBwL003adg13ph";

  meta = {
    homepage = "https://norifm.com";
    changelog = "https://github.com/norifm/nori/blob/master/CHANGELOG.md";
    license = lib.licenses.agpl3Plus;
  };
}
