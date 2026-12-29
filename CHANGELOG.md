# Changelog

All notable changes to this project will be documented in this file.

## [3.2.0] - 2026-12-29

### Bug Fixes
- Keep the settings window open when rocas quits on macOS


### Features
- An icon in the menu bar of macOS


## [3.1.0] - 2026-12-29

### Bug Fixes
- Keep every comment and option when the settings window saves

- Stop an older or open rocas before installing over it

- Show the logo as the icon of the settings window


### Features
- A Windows installer, a tray icon and a settings window


## [3.0.0] - 2026-12-29

### Features
- Rules that convert, extract, download and run programs ⚠️ BREAKING

A rule now has conditions (folders, patterns, kinds, size, age) and a list of actions: move, copy, rename, convert, extract, download, run, trash and delete. New commands: `rocas get`, `rocas apply [--dry-run]` and `rocas check`.

On Windows, `--version` and `--setup` work in a shell again.

The code is split into four crates: rocas-system, rocas-actions, rocas-engine and rocas. A new action is one module and its entries in registry.rs and lib.rs.

**What breaks:** patterns ignore case, a relative destination starts at the folder of the file, and braces in a destination mark placeholders. [Upgrading](https://github.com/chikof/rocas/blob/main/docs/upgrading.md) lists the rest. Config files from 2.x still load.


## [2.0.0] - 2026-11-03

### Bug Fixes
- **test:** `DirWatcher` requires a `WatcherConfig` reference

- `self_update` version 0.43 is broken, downgraded to 0.42 in the meantime

- Just handle the boot subcommand

- Keep --boot out of the config layers

- Write log lines unbuffered and rotate next to the log file

- Print the banner in one write and ignore stderr errors

- Never organise rocas's own config file

- Watch for the config directory when it does not exist yet

- Remove the source only once the destination is durable

- Match globs without exponential backtracking

- Run the update check after watching has started

- Build cleanly on Windows

- Install automatic updates without a confirmation prompt


### Chores
- Update `self_update` i just had to specify the reqwest feature


### Dependencies
- **deps:** Update rust crate self_update to 0.43.0 (#9)

- **deps:** Update rust crate libc to v0.2.183 (#8)

- **deps:** Update forgeconf digest to b4b2e01 (#7)

- **deps:** Update softprops/action-gh-release action to v3 (#14)

- **deps:** Update rust crate self_update to 0.44.0 (#13)

- **deps:** Update rust crate libc to v0.2.186 (#12)

- **deps:** Update rust crate rustc-hash to v2.1.2 (#11)

- **deps:** Update lockfile to clear security advisories


### Features
- Add cli flags (clap) for configuration

- Config help arg

- Load configuration with the forgeconf derive API ⚠️ BREAKING

Use forgeconf 1.0.0 from crates.io for the config file, environment and command line, and drop clap. A missing config file now means defaults.

log_level is a typed enum, --version/-V is handled before loading, and the startup toggle is renamed from statup_toggle to startup_toggle.

**What breaks:** `rocas boot` is now `rocas --boot`; config flags are generated from the config shape.

- Make self-update an optional feature

- Pre-parse --boot and --version with the config's flag shapes

- Never overwrite when moving into a destination

- Drive every file through one non-blocking event loop ⚠️ BREAKING

A single thread owns the debounce, rename pairing and stability state and sleeps until the next deadline, so an idle daemon never wakes and a slow download no longer stalls events. Files already in their rule's destination are skipped, which ends re-trigger loops, and the config reloads on change.

feat!: configuration for settling, ignore list, conflicts and reload

watch_path is optional and resolved by effective_paths, paths are PathBuf, log_file falls back to the default path through log_path, and the new keys poll, settle_ms, max_wait_secs, ignore, scan_on_start, on_conflict and reload are loaded with their defaults.

**What breaks:** interval_millis only applies when poll is true.

- **nix:** Options for polling, settling, ignore, scan on start, conflicts and reload

- Reload the configuration on file events instead of polling

- Turn autostart on without toggling it

- Add a first-run setup wizard


### Miscellaneous
- Develop with devenv and one check gate

- **nix:** Take name and version from rocas/Cargo.toml and build without self-update

- Depend on forgeconf 1.0.0 from crates.io

- List every commit in the changelog, not only rocas/ ones

- **deps:** Update dirs to 7 and self_update to 1.3


## [1.4.0] - 2026-03-25

### Bug Fixes
- Files used to get corrupted if they were being downloaded + few optimizations


### Chores
- Release


### Dependencies
- **deps:** Update github artifact actions (#5)


### Features
- Auto restart rocas when after downloading update


## [1.3.2] - 2026-03-02

### Chores
- Remove unused changelog md

- Remove redundant /SUBSYSTEM:WINDOWS linker flag from .cargo/config.toml

- Release


### Dependencies
- **deps:** Update actions/cache action to v5 (#2)

- **deps:** Update actions/checkout action to v6 (#3)

- **deps:** Update forgeconf digest to a5f2c91 (#6)


## [1.3.1] - 2026-03-01

### Bug Fixes
- Initialise logger only once to avoid SetLoggerError


### Chores
- Release


### Features
- Print ASCII art banner with categorised config on startup


## [1.3.0] - 2026-03-01

### Chores
- Push changelog

- Release


### Features
- Add custom file logger with rotation

- Hide console window on Windows


## [1.2.3] - 2026-03-01

### Bug Fixes
- **release:** Fix cargo-release config and generate changelog


### Chores
- Credit aliwi

- Release


### Features
- Add watch_paths, debounce_ms, rename_timeout_ms to nix modules

- Embed Windows icon into binary via winres


### Miscellaneous
- Add renovate.json

- Merge pull request #1 from chikof/renovate/configure

chore: Configure Renovate


## [1.2.2] - 2026-03-01

### Bug Fixes
- Add missing data to the build

- **nix:** Remove extra =

- **nix:** It's pname not name

- Update Cargo.lock


### Chores
- Add cargo-release + git-cliff release pipeline

- Forgot to add the cargo-release package

- Exclude watcher crate from cargo-release

- Add git-cliff package


### Features
- Multi-dir watching, expose debounce knobs, fix windows bugs


## [1.2.1] - 2026-02-24

### Chores
- Add credits

- Refine readme

- Oopsie daisy

- Forgot to list the `auto_update` setting


### Features
- Add log_level config

- Nix modules

- Replace simple watcher for a more complete one using notify

- **release:** Prepare new version


## [1.1.1] - 2026-02-23

### Bug Fixes
- **ci:** It seems that macos removed upx?


### Features
- Functional autostart & auto update improvements

- **release:** Prepare new version


## [1.0.1] - 2026-02-20

### Chores
- Forgot to push the license


### Features
- Binary optimizations

- Prepare new release


## [1.0.0] - 2026-02-20

### Features
- First commit



