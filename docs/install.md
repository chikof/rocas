# Install rocas

## Windows, macOS and Linux

Download the archive for your system from [Releases](https://github.com/chikof/rocas/releases), extract it, and put `rocas` (`rocas.exe` on Windows) in a folder where it can stay. There are builds for x86_64 and aarch64. `SHA256SUMS` on the same page lists their checksums. These builds can [update themselves](#updates).

The binaries are not signed. On Windows, SmartScreen may stop the first start. Select **More info**, then **Run anyway**. On macOS, remove the quarantine mark with `xattr -d com.apple.quarantine rocas`.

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
- `rocas --boot` starts rocas when you sign in. Windows 11 24H2 and later open no window for it. Older versions show a console window for a moment.

## Updates

The release binaries look for a newer release on startup and log it. With `auto_update = true` they install it and restart. `check_for_updates = false` turns the check off.

At most once a month there is a release that only updates the libraries inside rocas. Its notes list them.

To build without self-update, install Rust 1.91 or newer and run:

```sh
cargo build --release --no-default-features
```

The binary is `target/release/rocas`.
