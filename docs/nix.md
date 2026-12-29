# Nix

## NixOS

Add the flake input and import the module:

```nix
# flake.nix
inputs.rocas.url = "github:chikof/rocas";
```

```nix
{ inputs, ... }: {
  imports = [ inputs.rocas.nixosModules.default ];

  services.rocas = {
    enable = true;
    watcher.watchPath = "/home/chiko/Downloads";
    rules = [
      { patterns = [ "*.pdf" ]; destination = "/home/chiko/Documents"; }
      {
        kinds = [ "video" ];
        actions = [ { convert = { to = "mp4"; }; } ];
        destination = "/home/chiko/Videos/{year}";
      }
    ];
  };
}
```

rocas runs as a system service under a dedicated `rocas` user. Change it with `services.rocas.user` and `services.rocas.group`. The user needs permission to read and write your folders. The config file is `/etc/rocas/rocas.toml`, and the log, the history and the lock are in `/var/lib/rocas`.

The service can write only to the absolute paths that the configuration names. Add other folders, such as one that a `run` action writes to, to `services.rocas.extraWritePaths`. To use `trash`, set `user` to your account and add `/home/<you>/.local/share/Trash` to `extraWritePaths`.

## Home Manager

Use Home Manager for a per-user install that starts when you log in.

```nix
# flake.nix
inputs.rocas.url = "github:chikof/rocas";
```

```nix
{ inputs, ... }: {
  imports = [ inputs.rocas.homeManagerModules.default ];

  programs.rocas = {
    enable = true;
    autostart = true;
    rules = [
      { patterns = [ "*.pdf" ]; destination = "~/Documents"; }
      { patterns = [ "*.jpg" "*.png" ]; destination = "~/Pictures"; }
    ];
  };
}
```

With `autostart`, rocas runs as a systemd user service on Linux and as a launchd agent on macOS. On Linux, manage it with:

```sh
systemctl --user status rocas
systemctl --user restart rocas
```

## Nix options

Most options map to the key of the same name in [Settings](settings.md), in camelCase: `watcher.settleMs` is `settle_ms`. Both modules use `services.rocas` or `programs.rocas` as the prefix.

| Option | Default | Description |
| ------ | ------- | ----------- |
| `package` | the flake's build | The rocas package |
| `extraPackages` | ffmpeg-headless, yt-dlp, curl, libarchive, gzip, bzip2, xz, zstd | Programs on the service's `PATH` |
| `extraWritePaths` | `[]` | NixOS only: more folders the service may write to |
| `autostart` | `true` | Home Manager only: start on login |
| `watcher.watchPath` | `null` | Folder to watch. `null` is Downloads (NixOS: `/home/<user>/Downloads`) |
| `watcher.watchPaths` | `[]` | Several folders. Wins over `watchPath` |
| `watcher.recursive` | `true` | Watch subfolders |
| `watcher.maxDepth` | `null` | Subfolder levels, `null` for no limit |
| `watcher.poll`, `watcher.intervalMillis` | `false`, `1000` | Poll instead of OS notifications |
| `watcher.debounceMs` | `50` | Window that merges events for one path |
| `watcher.settleMs` | `1000` | Time a file must stay unchanged |
| `watcher.maxWaitSecs` | `300` | Longest wait for that |
| `watcher.ignore` | `null` | Names never handled. `null` keeps the built-in list |
| `watcher.scanOnStart` | `false` | Handle files already there at startup |
| `watcher.rescan` | `null` | Look through the folders again this often |
| `misc.onConflict` | `"rename"` | `rename`, `skip` or `overwrite` |
| `misc.reload` | `true` | Reload the config when it changes |
| `misc.logLevel` | `"info"` | `trace`, `debug`, `info`, `warn` or `error` |
| `misc.logFile` | `null` | Log file (NixOS: `/var/lib/rocas/rocas.log`) |
| `misc.logMaxSizeMb`, `misc.logKeepFiles` | `10`, `3` | Log rotation |
| `misc.stateDir` | `null` | History and lock (NixOS: `/var/lib/rocas`) |
| `misc.workers` | `1` | Slow jobs that run at once |
| `tools.ffmpeg`, `tools.ffprobe`, `tools.ytDlp`, `tools.curl`, `tools.timeout` | `null` | Same keys as `[tools]` |
| `download.folder`, `download.maxSize`, `download.maxHeight`, `download.args` | `null`, `null`, `null`, `[]` | Same keys as `[download]` |
| `rules` | `[]` | Rules. Each accepts every key of a `[[rules]]` table, spelled as in the file |

`misc.checkForUpdates` and `misc.autoUpdate` have no effect with Nix, because the package is built without self-update. Update with `nix flake update`.
