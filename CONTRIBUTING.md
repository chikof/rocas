# Contributing

Contributions are welcome. For a major change, open an issue first. Bug fixes and improvements can go straight to a pull request.

## Development

The dev shell is [devenv](https://devenv.sh). Run `devenv shell` (or let direnv load it), then `check` runs the same gate as CI: formatting, clippy, tests, docs, `cargo deny`, shellcheck and a spell check. The Nix package and the NixOS and Home Manager modules come from `flake.nix`. The minimum supported Rust version is 1.91.

## Where things are

Each crate uses only the ones above it.

| Crate | Holds |
| ----- | ----- |
| `crates/rocas-system` | Everything asked of the operating system: moving files, the trash, the console, start on login, running programs. All unsafe code but one line is here |
| `crates/rocas-actions` | The actions a rule can take, and running them so that no file is lost |
| `crates/rocas-engine` | The config file, matching files to rules, and the daemon |
| `crates/rocas` | The program: flags, commands, setup wizard, settings window, icon menu, log and updates |
| `crates/rocas-launcher` | `rocasw.exe`, which starts rocas on Windows without a console window |

`installer/` holds the Windows installer. CI installs, uses and removes it with `installer/test.ps1`, uses the icon on macOS with `installer/test-macos.sh`, and keeps pictures of the menu and the settings.

## Adding an action

1. Write a module in `crates/rocas-actions/src` with the options of the action as a struct and an `impl Action`. `run.rs` is a short one to start from. Write results into `work.step()`: the rule then puts them in place, and a failure leaves nothing behind.
2. Name the module in `lib.rs` and add the action to `registry.rs`: the `ActionConfig` variant, its line in `compile` and in `to`, and an example. The compiler and a test point out what is missing.
3. Describe it under [Actions and destination](docs/rules.md#actions-and-destination).

The daemon, `rocas apply`, `rocas check` and the banner need no change.

## Releases

On the first of each month, a workflow updates the dependencies to the newest versions that are at least 14 days old. If that changes the program, and `main` has nothing else that is not released yet, it tests and builds the result on every system and releases it as a patch version.

Everything else is released by hand, from `main` as it is:

```sh
gh workflow run release.yml -f bump=minor                  # or patch, major
gh workflow run release.yml -f bump=minor -f dry_run=true  # publishes nothing
```

The version, the changelog and the tag come from the workflow. Do not edit them. `scripts/release.sh` decides and makes the commit; it can be tried in a clone.

Renovate opens pull requests for the updates that this leaves out: new major versions, and security fixes that cannot wait. After merging a security fix, start the monthly run yourself with `-f bump=dependencies`.
