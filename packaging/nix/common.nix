{ lib, client }:
let
  cargoToml = builtins.fromTOML (builtins.readFile ../../Cargo.toml);
  sources = builtins.fromJSON (builtins.readFile ./sources.json);

  # Cargo.lock includes optional and platform-specific dependencies. Keep every local crate
  # reachable from this client, including those needed by non-default feature combinations.
  lock = builtins.fromTOML (builtins.readFile ../../Cargo.lock);
  local = lib.filter (p: !(p ? source)) lock.package;
  deps = lib.listToAttrs (map (p: lib.nameValuePair p.name (p.dependencies or [ ])) local);
  needed = map (p: p.key) (builtins.genericClosure {
    startSet = [ { key = client; } ];
    operator = p:
      let
        names = map (dep: builtins.head (lib.splitString " " dep)) deps.${p.key};
      in
      map (key: { inherit key; }) (lib.filter (name: builtins.hasAttr name deps) names);
  });

  # Cargo discovers every workspace member's targets while loading the manifests.
  memberFiles = member:
    let
      dir = ../../. + "/${member}";
      manifest = builtins.fromTOML (builtins.readFile (dir + "/Cargo.toml"));
    in
    # These packages run install checks. Cargo's integration tests run in the Rust jobs.
    if builtins.elem manifest.package.name needed then
      lib.fileset.difference dir (lib.fileset.maybeMissing (dir + "/tests"))
    else lib.fileset.fileFilter (f: builtins.elem f.name [ "Cargo.toml" "lib.rs" "main.rs" ]) dir;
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
      (lib.fileset.unions (map memberFiles cargoToml.workspace.members))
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
