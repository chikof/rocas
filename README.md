<div align="center">

<img alt="rocas" src="docs/assets/logo.svg" width="150">

**Drop a file in a folder. rocas does the rest.**

[Install](docs/install.md) · [Rules](docs/rules.md) · [Recipes](docs/recipes.md) · [Settings](docs/settings.md)

<img alt="Files leave Downloads one by one. rocas moves a PDF to Documents, converts a video to mp4, turns a link into an mp3, and unpacks an archive." src="docs/assets/rocas.svg" width="880">

</div>

rocas watches your folders and handles each new file by the first rule that matches it. A rule can move, copy, rename, convert, extract, download, trash or delete the file, or hand it to any program. It is one small binary for Windows, macOS and Linux.

## A rule

```toml
# Every new video becomes an mp4 in a folder for its year.
[[rules]]
name = "Videos"
kinds = ["video"]
actions = [{ convert = { to = "mp4", original = "trash" } }]
destination = "~/Videos/{year}"
```

This one needs ffmpeg. More to copy: [save links as mp3](docs/recipes.md#save-links-as-mp3), [fit videos under an upload limit](docs/recipes.md#shrink-videos-for-an-upload-limit), [turn HEIC photos into JPG](docs/recipes.md#turn-heic-photos-into-jpg) and [clear out old installers](docs/recipes.md#trash-old-installers).

## Your files are safe

- Nothing is overwritten unless you ask for it.
- An original is removed only after the whole rule succeeded, and never if the file changed meanwhile.
- If a conversion would lose something, such as a sound track, rocas keeps the original and tells you.

[Safety](docs/rules.md#safety) has the details and the limits.

## Get started

**Windows.** Download and open [rocas-setup.exe](https://github.com/chikof/rocas/releases/latest/download/rocas-setup.exe). It is not signed, so Windows may warn: select **More info**, then **Run anyway**. Tick what rocas should sort, and it works from then on. Its icon next to the clock pauses it, switches rules and opens the settings.

**macOS and Linux.**

```sh
curl -fsSL https://raw.githubusercontent.com/chikof/rocas/main/scripts/install.sh | sh
```

Then run `rocas settings`. On macOS, rocas shows the same icon in the menu bar. [Install](docs/install.md) has the details, and [Nix](docs/nix.md) is for NixOS and Home Manager.

Prefer the terminal?

```sh
rocas --setup            # answer a few questions; writes rocas.toml
rocas check              # shows the rules and what is missing for them
rocas apply --dry-run    # shows which files match, changes nothing
rocas                    # watches until you stop it
```

rocas handles files that appear while it runs. To sort the files that are already there, run `rocas apply` once. To start it when you log in, run `rocas autostart on`.

## Documentation

| Page | What is in it |
| ---- | ------------- |
| [Install](docs/install.md) | The installer, the icon, optional programs, Windows notes, updates |
| [Rules](docs/rules.md) | Every condition, action and placeholder |
| [Recipes](docs/recipes.md) | Rules to copy |
| [Settings and commands](docs/settings.md) | The config file, flags, environment variables, commands |
| [Nix](docs/nix.md) | The NixOS and Home Manager modules |
| [Upgrade](docs/upgrading.md) | What changed since 2.x and 1.x |
| [Contributing](CONTRIBUTING.md) | The code, adding an action, releases |

## Credits

- [@Aliwizzz](https://github.com/Aliwizzz) - Logo/icon and idea
- [@prdgn52627](https://discord.com/users/726913634516860971) - Name and banner

## License

MIT. See [LICENSE](LICENSE) for details.
