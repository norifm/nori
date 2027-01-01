# Give Cargo the same dependency graph, target and features as the check, without
# making the compiled dependencies depend on the contents of Nori's source files.
{ lib, zstd, stdenv, uiCompiler }:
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

  inputs = [ ../../Cargo.toml ../../Cargo.lock ../../vendor ] ++ manifests;
  clean = packages:
    "cargo clean --offline --release --target ${stdenv.hostPlatform.rust.rustcTarget} "
    + lib.concatMapStringsSep " " (name: "-p ${lib.escapeShellArg name}") packages;

  deps = package.overrideAttrs (old: {
    src = lib.fileset.toSource {
      root = ../..;
      fileset = lib.fileset.unions inputs;
    };
    prePatch = lib.concatMapStrings stub workspace.members + (old.prePatch or "");
    doInstallCheck = false;
    dontFixup = true;
    # Never carry a stub binary, build script or fingerprint into the real build.
    installPhase = ''
      ${clean names}
      tar -I '${zstd}/bin/zstd -T0 -1' -cf "$out" target
    '';
  });

  # Match the desktop's feature resolution, including GTK, while compiling the real
  # Slint crate independently of changes to the rest of the workspace.
  desktop = package.pname == "nori-desktop";
  ui = deps.overrideAttrs (old: {
    src = lib.fileset.toSource {
      root = ../..;
      fileset = lib.fileset.unions (inputs ++ [
        ../../crates/desktop-ui
        ../../android/app/src/main/res/font/inter.ttf
        ../../android/app/src/main/res/font/literata.ttf
      ]);
    };
    env = old.env // { RUSTC_WRAPPER = uiCompiler; };
    prePatch = lib.concatMapStrings stub (lib.remove "crates/desktop-ui" workspace.members) + normalize;
    preBuild = restore + ''
      find target ! -type d -print0 | sort -z > "$TMPDIR/deps-files"
    '';
    installPhase = ''
      ${clean (lib.remove "nori-desktop-ui" names)}
      # Save the new files only. The dependency archive is nearly a gigabyte.
      find target ! -type d -print0 | sort -z | comm -z -13 "$TMPDIR/deps-files" - |
        tar -I '${zstd}/bin/zstd -T0 -1' -cf "$out" --null -T -
    '';
  });

  # nixpkgs copies vendored sources with fresh timestamps. Both trees are
  # inputs to deps, so keep Cargo from rebuilding their build scripts.
  normalize = ''
    find "$cargoDepsCopy" vendor -exec touch -h -r "$cargoDeps" {} +
  '';
  restore = ''
    tar -I ${zstd}/bin/zstd -xf ${deps}
  '';
in
package.overrideAttrs (old: {
  passthru = (old.passthru or { }) // { inherit deps; } // lib.optionalAttrs desktop { inherit ui; };
  prePatch = normalize + (old.prePatch or "");
  preBuild = restore + lib.optionalString desktop ''
    tar -I ${zstd}/bin/zstd -xf ${ui}
  '' + (old.preBuild or "");
} // lib.optionalAttrs desktop {
  env = old.env // { RUSTC_WRAPPER = uiCompiler; };
})
