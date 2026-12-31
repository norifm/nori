# Give Cargo the same dependency graph, target and features as the check, without
# making the compiled dependencies depend on the contents of Nori's source files.
{ lib, zstd, stdenv }:
package:
let
  workspace = (builtins.fromTOML (builtins.readFile ../../Cargo.toml)).workspace;
  members = map (member: ../../. + "/${member}") workspace.members;
  manifests = map (dir: dir + "/Cargo.toml") members;
  names = map (file: (builtins.fromTOML (builtins.readFile file)).package.name) manifests;
  stub = member:
    let
      exists = file: builtins.pathExists (../../. + "/${member}/${file}");
      dir = lib.escapeShellArg member;
    in
    ''
      mkdir -p ${dir}/src
    ''
    + lib.optionalString (exists "src/lib.rs") "touch ${dir}/src/lib.rs\n"
    + lib.optionalString (exists "src/main.rs") "echo 'fn main() {}' > ${dir}/src/main.rs\n"
    + lib.optionalString (exists "build.rs") "echo 'fn main() {}' > ${dir}/build.rs\n";

  deps = package.overrideAttrs (old: {
    src = lib.fileset.toSource {
      root = ../..;
      fileset = lib.fileset.unions ([ ../../Cargo.toml ../../Cargo.lock ../../vendor ] ++ manifests);
    };
    prePatch = lib.concatMapStrings stub workspace.members + (old.prePatch or "");
    doInstallCheck = false;
    dontFixup = true;
    # Never carry a stub binary, build script or fingerprint into the real build.
    installPhase = ''
      cargo clean --offline --release --target ${stdenv.hostPlatform.rust.rustcTarget} ${lib.concatMapStringsSep " " (name: "-p ${lib.escapeShellArg name}") names}
      tar -I '${zstd}/bin/zstd -T0 -1' -cf "$out" target
    '';
  });
in
package.overrideAttrs (old: {
  passthru = (old.passthru or { }) // { inherit deps; };
  # nixpkgs copies the vendored sources into each sandbox with fresh timestamps.
  # Cargo treats that as a change to build script inputs and rebuilds dependents.
  # Both trees are inputs to deps, so use the store timestamp for those files only.
  prePatch = ''
    find "$cargoDepsCopy" vendor -exec touch -h -r "$cargoDeps" {} +
  '' + (old.prePatch or "");
  preBuild = ''
    tar -I ${zstd}/bin/zstd -xf ${deps}
  '' + (old.preBuild or "");
})
