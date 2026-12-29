{
  pkgs,
  inputs,
  ...
}: let
  # Kept off PATH so it never shadows the nightly toolchain; the msrv check uses it.
  msrvToolchain = (inputs.rust-overlay.lib.mkRustBin {} pkgs).stable."1.91.0".minimal;
in {
  languages.rust = {
    enable = true;
    # rustfmt.toml uses nightly-only options and CI formats on nightly.
    channel = "nightly";
    components = ["rustc" "cargo" "clippy" "rustfmt" "rust-src" "rust-analyzer"];
  };

  packages = [
    pkgs.git
    pkgs.ffmpeg-headless
    pkgs.yt-dlp
    pkgs.git-cliff
    pkgs.imagemagick
    pkgs.shellcheck
    pkgs.typos
    pkgs.cargo-deny
    pkgs.cargo-nextest
    pkgs.cargo-edit
    pkgs.bacon
    pkgs.actionlint
  ];

  env = {
    LAZYVIM_RUST_DIAGNOSTICS = "bacon-ls";
    ROCAS_MSRV_TOOLCHAIN = "${msrvToolchain}";
  };

  # scripts/check.sh is the single gate.
  scripts.check.exec = ''
    exec "$DEVENV_ROOT/scripts/check.sh"
  '';

  enterShell = ''
    echo "rocas: run 'check' (gate)"
  '';
}
