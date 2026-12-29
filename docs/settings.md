# Settings and commands

## The settings window

`rocas settings`, or the icon next to the clock on Windows and macOS, opens a page to change the folders, the rules and the common options. It writes the config file described below and changes only what you changed there, so your comments stay. Rules with steps that the page cannot show stay as they are.

The page is served by rocas on your computer and reachable only from it. It ends when you close it.

## The config file

The config file is in one of these places:

- Windows: `%APPDATA%\rocas\rocas.toml`
- macOS: `~/Library/Application Support/rocas/rocas.toml`
- Linux: `~/.config/rocas/rocas.toml`

Without a config file rocas watches Downloads and has no rules. It reloads the file when you save it. If the new file is invalid, rocas logs the error and keeps the previous configuration.

A key that rocas does not know is logged as a warning, and `rocas check` lists it. Inside the options of an action, such as `{ move = { ... } }`, an unknown key is an error.

## Settings

All keys are optional. This block shows the defaults, and the commented keys have none.

```toml
[watcher]
# watch_path = "~/Downloads"      # one folder; the default is your Downloads folder
# watch_paths = ["~/Downloads", "~/Desktop"]   # several; wins over watch_path
recursive = false                 # also watch subfolders
# max_depth = 1                   # subfolder levels with recursive; no limit by default
poll = false                      # poll instead of OS notifications, for network drives
interval_millis = 1000            # polling interval, with poll
debounce_ms = 50                  # merge events for one path within this window
settle_ms = 1000                  # handle a file once unchanged this long
max_wait_secs = 300               # handle it anyway after this long, but never trash or delete it
ignore = ["*.part", "*.crdownload", "*.download", "*.partial", "*.tmp", "*.opdownload", ".~lock.*"]
scan_on_start = false             # also handle files already there at startup
# rescan = "1h"                   # look through the folders again this often

[misc]
on_conflict = "rename"            # "rename", "skip" or "overwrite"
reload = true                     # reload this file when it changes
tray = true                       # the icon next to the clock, on Windows and macOS
workers = 1                       # conversions, downloads and programs that run at once
log_level = "info"                # "trace", "debug", "info", "warn" or "error"
# log_file = "~/rocas.log"        # default: rocas.log in state_dir
log_max_size_mb = 10              # rotate above this size; 0 turns rotation off
log_keep_files = 3                # rotated files to keep
# state_dir = "~/.local/state/rocas"   # default: the config file's folder
check_for_updates = true          # release builds only
auto_update = false               # release builds only

[tools]
ffmpeg = "ffmpeg"
ffprobe = "ffprobe"
yt_dlp = "yt-dlp"
# curl = "/usr/bin/curl"          # default: the curl of your system
timeout = "1h"                    # stop a program that runs longer

[download]
# folder = "~/Downloads"          # default: your Downloads folder
max_size = "4 GB"                 # refuse larger files
max_height = 1080                 # highest video resolution to pick
args = []                         # extra yt-dlp options, e.g. "--cookies-from-browser=firefox"
```

A program that rocas starts at login can have a shorter `PATH` than your shell. If rocas then cannot find a tool, give its full path:

```toml
[tools]
ffmpeg = "/opt/homebrew/opt/ffmpeg-full/bin/ffmpeg"
ffprobe = "/opt/homebrew/opt/ffmpeg-full/bin/ffprobe"
yt_dlp = "/opt/homebrew/bin/yt-dlp"
```

## Flags and environment variables

Every key except the rules can also be a flag or an environment variable. The environment wins over the file, and a flag wins over both.

- A flag is the section and key with dashes: `--watcher.max-depth 2`, `--tools.yt-dlp /usr/bin/yt-dlp`. An on/off flag takes no value: `--watcher.recursive`, `--no-misc.check-for-updates`.
- A variable is `ROCAS_<SECTION>_<OPTION>`: `ROCAS_MISC_LOG_LEVEL=debug`. Separate list items with commas.
- `ROCAS_CONFIG` or `--config FILE` selects another config file.
- `rocas --help` lists every flag with its variable and default.

## Files

The log (`rocas.log`), the history of handled files (`history`) and the lock (`rocas.lock`) are in `misc.state_dir`, which is the folder of the config file by default. The lock allows one watching rocas per state folder.

## Commands

| Command | What it does |
| ------- | ------------ |
| `rocas` | Watches the folders |
| `rocas get URL... [--to DIR] [--audio]` | Downloads links into `DIR` or `download.folder` and prints the files. `--audio` is `audio_only` |
| `rocas apply [PATH]... [--dry-run]` | Runs the rules once on the watched folders, or on the given files and folders. A given folder follows `watcher.recursive` and `watcher.max_depth`. `--dry-run` only lists matches |
| `rocas settings` | Opens the settings window |
| `rocas autostart on`, `rocas autostart off` | Starts rocas on login, or not |
| `rocas quit` | Ends the running rocas. A file it is working on stays where it is |
| `rocas check` | Prints the watched folders and rules. Reports missing folders, drives and programs, unknown keys, and likely mistakes such as a rule that never applies. It exits with an error if it reports a problem |
| `rocas --setup` | Writes a config file from your answers. Asks before it replaces one |
| `rocas --boot`, `-b` | Turns start on login on or off, then watches |
| `rocas --config FILE` | Uses another config file. Works with the commands above |
| `rocas --version`, `-V` | Prints the version |

Run plain `rocas` in a terminal without a config file and it offers the setup wizard.

Start on login uses a `Run` registry value on Windows, a launch agent on macOS and a systemd user service on Linux. It remembers `--config`.
