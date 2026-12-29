# Recipes

Copy a recipe into your config file above your broader rules, such as the ones `rocas --setup` writes or the ones in the README. The first match wins, so a broad rule that comes first takes the file.

A rule without `folders` applies to every watched folder, including the folders that other rules add with `folders`.

## Save links as mp3

A link that you save into this folder becomes an mp3 in `~/Music`. This needs yt-dlp and ffmpeg. Create the folder first.

```toml
[[rules]]
name = "Music links"
folders = ["~/Downloads/Music links"]
patterns = ["*.url", "*.webloc", "*.desktop", "*.txt"]
actions = [
  { download = { audio_only = true, original = "trash" } },
  { convert = "mp3" },
]
destination = "~/Music"
```

## Trash old installers

Trash installers after 30 days. This rule turns on the hourly look described under [Conditions](rules.md#conditions).

```toml
[[rules]]
name = "Old installers"
kinds = ["installer"]
older_than = "30d"
actions = ["trash"]
```

## Shrink videos for an upload limit

Shrink videos for a chat app's upload limit:

```toml
[[rules]]
name = "Shrink for chat"
folders = ["~/Videos/Share"]
kinds = ["video"]
actions = [{ convert = { to = "mp4", max_size = "10 MB" } }]
destination = "~/Videos/Shrunk"
```

## Turn HEIC photos into JPG

Turn iPhone HEIC photos into JPG. This needs FFmpeg 8.1 or newer, because older versions write only one tile of the photo.

```toml
[[rules]]
name = "HEIC to JPG"
patterns = ["*.heic", "*.heif"]
actions = [{ convert = { to = "jpg", quality = "high" } }]
destination = "~/Pictures"
```

## Unpack archives

Unpack archives and trash them:

```toml
[[rules]]
name = "Unpack"
kinds = ["archive"]
actions = [{ extract = { to = "~/Unpacked", original = "trash" } }]
```

## Download, then convert

Download into one folder, then convert what arrives there. Create both folders first.

```toml
[[rules]]
name = "Fetch links"
folders = ["~/Downloads/Links"]
patterns = ["*.url", "*.webloc", "*.desktop", "*.txt"]
actions = [{ download = { to = "~/Downloads/Incoming", original = "trash" } }]

[[rules]]
name = "Convert downloads"
folders = ["~/Downloads/Incoming"]
kinds = ["video"]
actions = [{ convert = { to = "mp4", original = "trash" } }]
destination = "~/Videos"
```

## Back up a folder

Back up a folder. While rocas runs, each change to a file adds a new copy, such as `todo.md` and then `todo (1).md`. Files that have the same name in different subfolders are numbered the same way, so none replaces another. Deleting a file leaves its copies.

```toml
[[rules]]
name = "Back up notes"
folders = ["~/Documents/Notes"]
patterns = ["*"]
actions = [{ copy = "~/Backup/Notes" }]
```

## File photos by month

Rename photos by date and file them by month:

```toml
[[rules]]
name = "Camera photos"
patterns = ["IMG_*.jpg"]
actions = [{ rename = "{date} {name}" }]
destination = "~/Pictures/{year}/{month}"
```
