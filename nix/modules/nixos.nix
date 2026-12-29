# NixOS module for rocas — system-wide install with a systemd system service.
# Usage in a NixOS configuration:
#
#   services.rocas = {
#     enable = true;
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
  cfg = config.services.rocas;

  common = import ./common.nix {
    inherit
      lib
      pkgs
      self
      cfg
      ;
    opt = options.services.rocas;
    watchPath = {
      default = "/home/${cfg.user}/Downloads";
      defaultText = lib.literalExpression ''"/home/''${config.services.rocas.user}/Downloads"'';
      description = ''
        Directory to watch. null lets rocas pick the Downloads directory
        of the service user.
      '';
    };
    logFile = {
      default = "/var/lib/rocas/rocas.log";
      description = ''
        Path to the log file. The default lives in the service's state
        directory; null puts rocas.log in misc.stateDir.
      '';
    };
    stateDir = {
      default = "/var/lib/rocas";
      description = ''
        Where rocas keeps its lock and the list of handled files. null falls
        back to the directory of the config file, which is read-only here.
      '';
    };
  };

  # Folders that move, copy, extract and download actions name.
  actionTargets =
    rule:
    lib.concatMap (
      action:
      lib.optionals (builtins.isAttrs action) (
        map (step: if builtins.isString step then step else step.to or null) (
          builtins.attrValues (
            builtins.intersectAttrs {
              move = null;
              copy = null;
              extract = null;
              download = null;
            } action
          )
        )
      )
    ) (rule.actions or [ ]);

  # The part of an absolute path that is the same for every file.
  fixedPart =
    path:
    if lib.hasInfix "{" path then
      builtins.head (builtins.match "(.*)/[^/]*" (builtins.head (lib.splitString "{" path)))
    else
      path;

  configured =
    cfg.watcher.watchPaths
    ++ [
      cfg.watcher.watchPath
      cfg.download.folder
      cfg.misc.stateDir
    ]
    ++ lib.concatMap (
      rule: (rule.folders or [ ]) ++ [ rule.destination ] ++ actionTargets rule
    ) cfg.rules
    ++ cfg.extraWritePaths;

  # Relative and `~` paths are unknown here. "/" would undo ProtectSystem.
  writePaths = lib.unique (
    lib.filter (path: path != "" && path != "/") (
      map fixedPart (lib.filter (path: path != null && lib.hasPrefix "/" path) configured)
    )
  );
in
{
  options.services.rocas = common.options // {
    user = lib.mkOption {
      type = lib.types.str;
      default = "rocas";
      description = "User account under which rocas runs.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "rocas";
      description = "Group under which rocas runs.";
    };

    extraWritePaths = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = ''
        Folders the service may write to besides those the configuration
        names, for example what a `run` action changes. The service cannot
        create a folder that is missing when it starts, unless its parent is
        writable.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    inherit (common) warnings;

    users.users.${cfg.user} = lib.mkIf (cfg.user == "rocas") {
      isSystemUser = true;
      group = cfg.group;
      description = "rocas service user";
    };
    users.groups.${cfg.group} = lib.mkIf (cfg.group == "rocas") { };

    # rocas reads $XDG_CONFIG_HOME/rocas/rocas.toml, so the service points
    # XDG_CONFIG_HOME at /etc.
    environment.etc."rocas/rocas.toml".source = common.configFile;

    systemd.services.rocas = {
      description = "rocas file organizer";
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ];
      restartTriggers = [ common.configFile ];

      environment.XDG_CONFIG_HOME = "/etc";
      path = cfg.extraPackages;

      serviceConfig = {
        ExecStart = "${cfg.package}/bin/rocas";
        User = cfg.user;
        Group = cfg.group;
        StateDirectory = "rocas";
        Restart = "on-failure";
        RestartSec = "5s";
        # Hardening
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = "read-only";
        # "-": a missing folder must not stop the service from starting.
        # Quoted and %-escaped, as systemd splits on spaces and expands %.
        ReadWritePaths = map (
          path: builtins.toJSON "-${lib.replaceStrings [ "%" ] [ "%%" ] path}"
        ) writePaths;
        PrivateTmp = true;
      };
    };
  };
}
