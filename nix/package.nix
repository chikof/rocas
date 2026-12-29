# Builds the rocas binary using crane + fenix.
# Called from flake.nix with: craneLib 
{ craneLib, pkgs, ... }:

let
  # crane does not follow `version.workspace = true`.
  inherit ((builtins.fromTOML (builtins.readFile ../Cargo.toml)).workspace.package) version;

  commonArgs = {
    pname = "rocas";
    inherit version;
    # The settings page and the icon belong to the program too.
    src = pkgs.lib.cleanSourceWith {
      src = ../.;
      filter =
        path: type:
        craneLib.filterCargoSources path type || builtins.match ".*/crates/.*\\.(html|ico|png)" path != null;
    };
    strictDeps = true;
    # Self-update is off: nix manages updates, and it is most of the binary.
    cargoExtraArgs = "--locked --no-default-features";
    cargoTestExtraArgs = "--workspace";
    # All tests stay on: a writable HOME is the only thing the sandbox lacks
    # for them, which is less than splitting off the end-to-end tests.
    preCheck = "export HOME=$TMPDIR";
  };
in
craneLib.buildPackage commonArgs
