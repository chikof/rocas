# The options the NixOS and Home Manager modules share, and the rocas.toml
# built from them.
{
  lib,
  pkgs,
  self,
  # The module's own `config` and `options` subtrees.
  cfg,
  opt,
  # mkOption arguments that differ: default and description.
  watchPath,
  logFile,
  stateDir,
}:

let
  tomlFormat = pkgs.formats.toml { };

  optionalStr =
    description:
    lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      inherit description;
    };

  # null leaves a key out of the file, so rocas uses its own default.
  toml = lib.filterAttrs (_: table: table != { }) (
    lib.filterAttrsRecursive (_: v: v != null) {
      watcher = {
        watch_path = cfg.watcher.watchPath;
        watch_paths = cfg.watcher.watchPaths;
        recursive = cfg.watcher.recursive;
        max_depth = cfg.watcher.maxDepth;
        poll = cfg.watcher.poll;
        interval_millis = cfg.watcher.intervalMillis;
        debounce_ms = cfg.watcher.debounceMs;
        settle_ms = cfg.watcher.settleMs;
        max_wait_secs = cfg.watcher.maxWaitSecs;
        ignore = cfg.watcher.ignore;
        scan_on_start = cfg.watcher.scanOnStart;
        rescan = cfg.watcher.rescan;
      };
      misc = {
        check_for_updates = cfg.misc.checkForUpdates;
        auto_update = cfg.misc.autoUpdate;
        log_level = cfg.misc.logLevel;
        log_file = cfg.misc.logFile;
        log_max_size_mb = cfg.misc.logMaxSizeMb;
        log_keep_files = cfg.misc.logKeepFiles;
        on_conflict = cfg.misc.onConflict;
        reload = cfg.misc.reload;
        state_dir = cfg.misc.stateDir;
        workers = if cfg.misc.workers == 1 then null else cfg.misc.workers;
      };
      tools = {
        inherit (cfg.tools)
          ffmpeg
          ffprobe
          curl
          timeout
          ;
        yt_dlp = cfg.tools.ytDlp;
      };
      download = {
        folder = cfg.download.folder;
        max_size = cfg.download.maxSize;
        max_height = cfg.download.maxHeight;
        args = if cfg.download.args == [ ] then null else cfg.download.args;
      };
      rules = map (lib.filterAttrs (
        key: v: v != null && !(key == "patterns" && v == [ ])
      )) cfg.rules;
    }
  );
in
{
  configFile = tomlFormat.generate "rocas.toml" toml;

  warnings = lib.optional (
    opt.watcher.renameTimeoutMs.highestPrio < (lib.mkOptionDefault null).priority
  ) "The option `${opt.watcher.renameTimeoutMs}' is no longer used by rocas; remove it.";

  options = {
    enable = lib.mkEnableOption "rocas file organizer";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      description = "The rocas package to use.";
    };

    extraPackages = lib.mkOption {
      type = lib.types.listOf lib.types.package;
      default = [
        pkgs.ffmpeg-headless
        pkgs.yt-dlp
        pkgs.curl
        pkgs.libarchive
        pkgs.gzip
        pkgs.bzip2
        pkgs.xz
        pkgs.zstd
      ];
      defaultText = lib.literalExpression "[ pkgs.ffmpeg-headless pkgs.yt-dlp pkgs.curl pkgs.libarchive pkgs.gzip pkgs.bzip2 pkgs.xz pkgs.zstd ]";
      description = "Programs on the PATH of the rocas service, for its actions.";
    };

    watcher = {
      watchPath = lib.mkOption (
        {
          type = lib.types.nullOr lib.types.str;
        }
        // watchPath
      );
      watchPaths = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        description = ''
          Additional directories to watch simultaneously. When non-empty,
          takes precedence over watchPath. All paths share the same
          recursive, maxDepth, and timing settings.
        '';
      };
      recursive = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Watch subdirectories recursively.";
      };
      maxDepth = lib.mkOption {
        type = lib.types.nullOr lib.types.int;
        default = null;
        description = "Maximum recursion depth (null = unlimited).";
      };
      poll = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Poll for changes instead of using OS notifications. Turn this on
          for network drives, where the OS does not report changes.
        '';
      };
      intervalMillis = lib.mkOption {
        type = lib.types.int;
        default = 1000;
        description = "Polling interval in milliseconds. Only used when poll is true.";
      };
      debounceMs = lib.mkOption {
        type = lib.types.int;
        default = 50;
        description = ''
          Events within this window (ms) for the same path are collapsed
          into one. Increase on slow network drives or when batch copy
          tools fire many rapid events.
        '';
      };
      renameTimeoutMs = lib.mkOption {
        type = lib.types.int;
        default = 50;
        description = "No longer used by rocas; setting it only prints a warning.";
      };
      settleMs = lib.mkOption {
        type = lib.types.int;
        default = 1000;
        description = ''
          Move a file once its size and modification time have been
          unchanged for this long (ms).
        '';
      };
      maxWaitSecs = lib.mkOption {
        type = lib.types.int;
        default = 300;
        description = ''
          Move a file anyway after waiting this long (s) for it to settle.
          A warning is logged when this limit is hit.
        '';
      };
      ignore = lib.mkOption {
        type = lib.types.nullOr (lib.types.listOf lib.types.str);
        default = null;
        example = [
          "*.part"
          "*.crdownload"
        ];
        description = ''
          Filename globs that are never moved. null keeps rocas's built-in
          list (`*.part`, `*.crdownload`, `*.download`, `*.partial`,
          `*.tmp`, `*.opdownload`, `.~lock.*`); a list replaces it.
        '';
      };
      scanOnStart = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = "Organize files already present in the watched directories at startup.";
      };
      rescan = optionalStr ''
        Look through the watched directories again this often, such as
        "1h". null leaves it off unless a rule uses `older_than`.
      '';
    };

    misc = {
      checkForUpdates = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "No-op in Nix-managed installs — update via your flake instead.";
      };
      autoUpdate = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = "No-op in Nix-managed installs — update via your flake instead.";
      };
      logLevel = lib.mkOption {
        type = lib.types.enum [
          "trace"
          "debug"
          "info"
          "warn"
          "error"
        ];
        default = "info";
        description = "Log verbosity.";
      };
      logFile = lib.mkOption (
        {
          type = lib.types.nullOr lib.types.str;
        }
        // logFile
      );
      logMaxSizeMb = lib.mkOption {
        type = lib.types.int;
        default = 10;
        description = "Rotate the log file when it exceeds this size in megabytes. 0 disables rotation.";
      };
      logKeepFiles = lib.mkOption {
        type = lib.types.int;
        default = 3;
        description = "Number of rotated log files to keep alongside the active log.";
      };
      onConflict = lib.mkOption {
        type = lib.types.enum [
          "rename"
          "skip"
          "overwrite"
        ];
        default = "rename";
        description = ''
          What to do when the destination already has a file with that
          name: `rename` keeps both ("name (1).ext"), `skip` leaves the
          incoming file where it is, `overwrite` replaces the existing file.
        '';
      };
      reload = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Reload rocas.toml when it changes.";
      };
      stateDir = lib.mkOption (
        {
          type = lib.types.nullOr lib.types.str;
        }
        // stateDir
      );
      workers = lib.mkOption {
        type = lib.types.int;
        default = 1;
        description = "How many conversions, downloads and other slow jobs run at once.";
      };
    };

    tools = {
      ffmpeg = optionalStr "ffmpeg program; null looks up `ffmpeg` on PATH.";
      ffprobe = optionalStr "ffprobe program; null looks up `ffprobe` on PATH.";
      ytDlp = optionalStr "yt-dlp program; null looks up `yt-dlp` on PATH.";
      curl = optionalStr "curl program; null uses the one on PATH.";
      timeout = optionalStr ''Stop a program that runs longer than this, such as "2h". null means 1 hour.'';
    };

    download = {
      folder = optionalStr "Where downloads go; null uses the Downloads directory.";
      maxSize = optionalStr ''Refuse files larger than this, such as "500 MB". null means 4 GB.'';
      maxHeight = lib.mkOption {
        type = lib.types.nullOr lib.types.int;
        default = null;
        description = "Highest video resolution to pick, in lines. null means 1080.";
      };
      args = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ ];
        example = [ "--cookies-from-browser=firefox" ];
        description = "Extra yt-dlp options.";
      };
    };

    rules = lib.mkOption {
      type = lib.types.listOf (
        lib.types.submodule {
          freeformType = tomlFormat.type;
          options = {
            name = optionalStr "Shown in the log.";
            patterns = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
              description = "Glob patterns to match.";
            };
            destination = optionalStr "Directory the file ends up in, after `actions`.";
          };
        }
      );
      default = [ ];
      description = ''
        File matching rules; the first match wins. Besides the options below,
        every key of a `[[rules]]` table in rocas.toml can be set, spelled as
        in the file (`kinds`, `min_size`, `actions`, ...).
      '';
      example = lib.literalExpression ''
        [
          { patterns = [ "*.pdf" ]; destination = "/home/alice/Documents"; }
          {
            kinds = [ "video" ];
            actions = [ { convert = { to = "mp4"; }; } ];
            destination = "/home/alice/Videos/{year}";
          }
        ]
      '';
    };
  };
}
