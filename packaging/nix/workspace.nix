{ lib }:
let
  workspace = (builtins.fromTOML (builtins.readFile ../../Cargo.toml)).workspace;

  # Both package sources and dependency stubs need concrete paths before Cargo runs.
  expand = member:
    if !lib.hasSuffix "/*" member then [ member ] else
    let
      parent = lib.removeSuffix "/*" member;
      dir = ../../. + "/${parent}";
      crates = lib.filterAttrs (
        name: type: type == "directory" && builtins.pathExists (dir + "/${name}/Cargo.toml")
      ) (builtins.readDir dir);
    in
    map (name: "${parent}/${name}") (builtins.attrNames crates);
in
workspace // {
  members = lib.subtractLists (workspace.exclude or [ ]) (lib.concatMap expand workspace.members);
}
