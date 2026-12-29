# Home Manager module for rocas — per-user install that starts on login: a
# systemd user service on Linux, a launchd agent on macOS.
#
# Usage in a Home Manager configuration:
#
#   programs.rocas = {
#     enable    = true;
#     autostart = true;
#     watcher.watchPath = "/home/alice/Downloads";
#     rules = [
#       { patterns = [ "*.pdf" ]; destination = "/home/alice/Documents"; }
#     ];
#   };
{ self }:
{
  config,
  options,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.rocas;

  common = import ./common.nix {
    inherit
      lib
      pkgs
      self
      cfg
      ;
    opt = options.programs.rocas;
    watchPath = {
      default = null;
      description = "Directory to watch. null watches your Downloads directory.";
    };
    logFile = {
      default = null;
      description = ''
        Path to the log file. null puts rocas.log in misc.stateDir,
        ~/.config/rocas on Linux.
        Example: "''${config.home.homeDirectory}/.local/share/rocas/rocas.log"
      '';
    };
    stateDir = {
      default = null;
      description = ''
        Where rocas keeps its log, its lock and the list of handled files.
        null uses the directory of the config file.
      '';
    };
  };

  # A service does not get the login PATH; `run` actions need the user's
  # programs.
  path = lib.concatStringsSep ":" [
    (lib.makeBinPath (cfg.extraPackages ++ [ config.home.profileDirectory ]))
    "/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin"
  ];
in
{
  options.programs.rocas = common.options // {
    autostart = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Start rocas automatically on login via a systemd user service, or a
        launchd agent on macOS.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    inherit (common) warnings;

    home.packages = [ cfg.package ];

    # Where rocas looks by default: ~/.config on Linux, Application Support
    # on macOS.
    xdg.configFile."rocas/rocas.toml" = lib.mkIf (!pkgs.stdenv.hostPlatform.isDarwin) {
      source = common.configFile;
    };
    home.file."Library/Application Support/rocas/rocas.toml" = lib.mkIf pkgs.stdenv.hostPlatform.isDarwin {
      source = common.configFile;
    };

    # Systemd user service — starts on graphical login, restarts on failure.
    # To manage manually: systemctl --user {start,stop,status} rocas
    systemd.user.services.rocas = lib.mkIf (cfg.autostart && pkgs.stdenv.hostPlatform.isLinux) {
      Unit = {
        Description = "rocas file organizer";
        After = [ "graphical-session.target" ];
        PartOf = [ "graphical-session.target" ];
      };
      Service = {
        ExecStart = "${cfg.package}/bin/rocas";
        Environment = "PATH=${path}";
        Restart = "on-failure";
        RestartSec = "5s";
      };
      Install.WantedBy = [ "graphical-session.target" ];
    };

    launchd.agents.rocas = lib.mkIf (cfg.autostart && pkgs.stdenv.hostPlatform.isDarwin) {
      enable = true;
      config = {
        ProgramArguments = [ "${cfg.package}/bin/rocas" ];
        EnvironmentVariables.PATH = path;
        RunAtLoad = true;
        KeepAlive.SuccessfulExit = false;
      };
    };
  };
}
