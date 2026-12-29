# Install rocas

## Windows

Download [rocas-setup.exe](https://github.com/chikof/rocas/releases/latest/download/rocas-setup.exe) and open it. It needs no administrator rights. It asks whether to start rocas when you sign in, and whether to install ffmpeg and yt-dlp too. At the end the settings open, where you choose what rocas sorts.

The installer is not signed, so SmartScreen may stop it. Select **More info**, then **Run anyway**.

rocas then runs in the background, with [an icon](#the-icon) next to the clock. Uninstall rocas in the Windows settings, under **Apps**. Your rules stay in `%APPDATA%\rocas`.

## macOS and Linux

```sh
curl -fsSL https://raw.githubusercontent.com/chikof/rocas/main/scripts/install.sh | sh
```

The script downloads the latest release for your system, compares it with its checksum and puts it in `~/.local/bin`. Set `ROCAS_DIR` for another folder. Then run `rocas settings` to choose what rocas sorts and to start it.

## The icon

On Windows and macOS, rocas shows an icon next to the clock while it runs. Windows may hide new icons behind the arrow there. Right-click the icon, or click it on macOS, to:

- pause rocas; files that arrive meanwhile are handled when it goes on
- switch single rules on and off
- turn starting at sign-in on or off
- open the settings or the log
- quit

To hide the icon, clear it in the settings, or set `tray = false` under `[misc]`.

## By hand

[Releases](https://github.com/chikof/rocas/releases) has an archive for each system, for x86_64 and aarch64, and `SHA256SUMS` with their checksums. Extract the program and put it in a folder where it can stay. If macOS refuses to open it, run `xattr -d com.apple.quarantine rocas`.

All of these builds can [update themselves](#updates).

For NixOS and Home Manager, see [Nix](nix.md).

## Optional programs

Moving, copying, renaming, trashing and deleting need no other program.

| Program | Used for |
| ------- | -------- |
| ffmpeg (includes ffprobe) | `convert` |
| yt-dlp | Downloads from video and music sites |
| curl | Direct downloads and updates |
| tar | Updates, and `extract` on Windows and macOS |
| bsdtar, unzip, 7-Zip | `extract` of zip, 7z and rar on Linux |
| gzip, bzip2, xz, zstd | `extract` of single compressed files |

Windows 10 and later, macOS, and most Linux systems ship curl and tar. On Linux, bsdtar alone reads zip, 7z, rar and tar. Without it, rocas uses GNU tar, `unzip` or `7z`, depending on the format.

On macOS, run `brew install ffmpeg-full yt-dlp`. The plain `ffmpeg` of Homebrew cannot write WebP. Homebrew does not put `ffmpeg-full` on `PATH`, so name it in the config file:

```toml
[tools]
ffmpeg = "/opt/homebrew/opt/ffmpeg-full/bin/ffmpeg"
ffprobe = "/opt/homebrew/opt/ffmpeg-full/bin/ffprobe"
```

On an Intel Mac, the paths start with `/usr/local` instead of `/opt/homebrew`.

## Windows notes

- Install ffmpeg and yt-dlp with `winget install Gyan.FFmpeg yt-dlp.yt-dlp`, then open a new terminal.
- The config file is `%APPDATA%\rocas\rocas.toml`.
- In TOML, write Windows paths in single quotes, such as `'C:\Users\me\Videos'`. In double quotes a backslash starts an escape. Forward slashes also work.
- `rocas autostart on` starts rocas when you sign in. With the installer, no window opens for it. Without it, Windows versions before 11 24H2 show a console window for a moment.

## Updates

The release binaries look for a newer release on startup and log it. With `auto_update = true` they install it and restart. `check_for_updates = false` turns the check off.

At most once a month there is a release that only updates the libraries inside rocas. Its notes list them.

To build without self-update, install Rust 1.91 or newer and run:

```sh
cargo build --release --no-default-features
```

The binary is `target/release/rocas`.
