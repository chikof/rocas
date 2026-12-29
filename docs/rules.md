# Rules

Each `[[rules]]` table needs at least one condition, plus `actions`, `destination` or both. A rule without a condition takes no file. The first rule whose conditions all hold takes the file, and no other rule sees it. Put narrow rules before broad ones.

`enabled = false` switches a rule off without removing it. `name` appears in the log. Give each rule its own name. If two rules share one, rocas warns and numbers the second. `on_conflict` overrides `misc.on_conflict` for one rule.

## Conditions

| Key | Example | The file must |
| --- | ------- | ------------- |
| `folders` | `["~/Downloads/Phone"]` | Be in one of these folders or below. rocas watches them too |
| `patterns` | `["IMG_*", "*.mov"]` | Match one of these globs |
| `exclude` | `["*draft*"]` | Match none of these globs |
| `kinds` | `["image", "video"]` | Be one of these kinds |
| `min_size` | `"1 MB"` | Be at least this big |
| `max_size` | `"2 GiB"` | Be at most this big |
| `older_than` | `"30d"` | Have last changed longer ago than this |
| `newer_than` | `"1h30m"` | Have changed more recently than this |

- **Globs.** `*` matches any characters except `/`, `**` also matches `/`, and `?` matches one character. Case does not matter for ASCII letters. A glob with a `/` is matched against the whole path, any other glob against the file name.
- **Sizes** take `B`, `KB`, `MB`, `GB`, `TB`, `KiB`, `MiB`, `GiB` or `TiB`. **Times** take `s`, `m`, `h` and `d`.
- **Every file.** Use `patterns = ["*"]`.
- **Age.** If a rule has `older_than`, rocas looks every hour for files that have become old enough, also among those that were there before rocas started. All other rules see such files only with `scan_on_start` or `rescan`.
- **Subfolders.** A folder in `folders` is watched like a watch path. Its subfolders count only with `watcher.recursive = true`.
- **Links and trash.** rocas does not follow a symlinked folder below a watched folder. A watched folder can itself be a symlink. rocas skips trash folders.

| Kind | Extensions |
| ---- | ---------- |
| `image` | jpg jpeg png gif webp svg heic heif avif bmp tif tiff jxl ico raw cr2 nef arw dng |
| `video` | mp4 mkv mov avi webm m4v wmv flv mpg mpeg 3gp ogv |
| `audio` | mp3 flac wav ogg oga m4a opus aac wma aiff aif mid midi |
| `document` | pdf doc docx odt txt md rtf xls xlsx ods ppt pptx odp csv epub mobi |
| `archive` | zip tar gz tgz xz txz bz2 tbz2 tbz zst tzst 7z rar |
| `installer` | deb rpm appimage dmg pkg exe msi msix flatpakref apk |
| `link` | url webloc desktop |

## Actions and destination

`actions` run in order, each on the file the one before it produced. `destination` is a last `move` after them. A folder that starts with `~` is under your home folder. A relative folder starts at the folder of the file, so `destination = "PDF"` moves `~/Downloads/a.pdf` to `~/Downloads/PDF/a.pdf`.

| Action | The next action gets |
| ------ | -------------------- |
| `move`, `rename` | The same file in its new place or with its new name |
| `copy` | The original, not the copy |
| `convert` | The converted file |
| `extract` | The archive, not the unpacked folder |
| `download` | Each downloaded file |
| `run` | The `output` file, or the same file without `output` |
| `trash`, `delete` | Nothing. No action or `destination` may follow |

`convert`, `extract`, `download` and `run` take an `original` option for the file they read: `"keep"` (default), `"trash"` or `"delete"`. rocas removes the original only after the whole rule succeeded. With `"trash"` or `"delete"`, a result with the same name takes the original's place instead of becoming `name (1)`.

## Placeholders

Placeholders work in `destination`, `to`, `name`, `command` and `output`.

| Placeholder | Value for `~/Downloads/Report.PDF` |
| ----------- | ---------------------------------- |
| `{name}` | `Report.PDF` |
| `{stem}` | `Report` |
| `{ext}` | `pdf` (lower case) |
| `{path}` | The full path of the file |
| `{dir}` | The full path of its folder |
| `{parent}` | `Downloads` |
| `{year}`, `{month}`, `{day}` | `2026`, `03`, `09` |
| `{date}` | `2026-03-09` |
| `{time}` | `14-05-09` |

Dates and times are when the file last changed, in local time. Write `{{` and `}}` for literal braces.

## Move and copy

`to` is the folder. `name` gives the file a new name. `on_conflict` decides what happens if the name is taken. The short form gives only the folder.

```toml
[[rules]]
name = "Invoices"
patterns = ["invoice*.pdf"]
actions = [
  { copy = "~/Backup" },
  { move = { to = "~/Documents/{year}", name = "{date} {name}", on_conflict = "skip" } },
]
```

`on_conflict = "rename"` (the default) keeps both files and names the new one `name (1).ext`. `"skip"` leaves the incoming file where it is. `"overwrite"` replaces the existing file.

## Rename

`to` is the new name, extension included. The file stays in its folder.

```toml
[[rules]]
name = "Screenshots"
patterns = ["Screenshot*.png"]
actions = [{ rename = "{date} {time}.{ext}" }]
```

The long form is `{ rename = { to = "{date} {name}", on_conflict = "skip" } }`.

## Convert

`convert` changes pictures, video and sound with ffmpeg. The short form gives only the format: `{ convert = "webm" }`.

| Option | Default | Effect |
| ------ | ------- | ------ |
| `to` | same format | `mp4`, `mkv`, `mov`, `webm`, `avi`, `gif`, `mp3`, `m4a`, `aac`, `ogg`, `opus`, `wav`, `flac`, `png`, `jpg`, `jpeg`, `webp`, `avif`, `bmp` or `tiff` |
| `quality` | `"medium"` | `"low"`, `"medium"` or `"high"` |
| `max_width`, `max_height` | none | Shrink to fit, never enlarge |
| `max_size` | none | Lower quality and dimensions until the file fits. The rule fails if it cannot |
| `normalize` | `false` | Even out loudness |
| `strip_metadata` | `false` | Drop title, location, camera and other metadata |
| `args` | `[]` | Extra ffmpeg output options, added last |
| `original` | `"keep"` | What happens to the input |

Without `to`, set `max_width`, `max_height`, `max_size`, `normalize`, `strip_metadata`, `args` or `quality = "low"`. A video converted to a sound format keeps only the sound. A video converted to a picture format becomes one frame. A file that already has the target format, with no other option set, stays as it is.

If the result holds less than the input, rocas keeps the original and logs a warning, whatever `original` says. This happens in these cases:

- An animation or a video becomes a still picture. Only GIF, WebP, and AVIF results keep the animation of a GIF, APNG, or WebP file, and a resized animated PNG stays animated.
- The input is a multi-page TIFF, an animated AVIF or HEIF file, or a JPEG with a video behind it (a motion photo).
- An audio track or an extra video track is missing.
- A subtitle track is missing from a video result. MP4, MOV, WebM, and MKV results can hold text subtitles. Only MKV results can hold picture subtitles.
- ffmpeg reports an error, or a GIF, PNG, or WebP file is cut off.
- The result is shorter than the input by more than 1 second and 2%, or a video loses more than 10% of its frames.

Reading an animated WebP file needs a recent FFmpeg: 9.1 works, 8.1 does not. With an older one the rule fails and the file stays.

Missing cover art and data tracks do not count. A video converted to a sound format drops its picture and subtitles on purpose, so rocas does not keep the original for them. If a later step of a rule loses something, rocas keeps the file that the rule started with.

With `strip_metadata = false`, camera data (EXIF) from JPEG, PNG, HEIC, HEIF, and AVIF pictures stays in JPG and PNG results. For PNG results this needs FFmpeg 8.1 or newer. Camera data is lost in WebP, AVIF, TIFF, and BMP results, and from WebP to JPG. The log line then ends in `(without camera data)`. rocas does not check TIFF sources for camera data, so they get no such note. Lost camera data alone does not make rocas keep the original. If you need the data, leave `original` at `"keep"`.

```toml
[[rules]]
name = "Small pictures"
kinds = ["image"]
min_size = "5 MB"
actions = [{ convert = { to = "jpg", max_width = 2560, max_height = 2560, strip_metadata = true } }]
destination = "~/Pictures/Small"
```

## Extract

`extract` unpacks zip, tar (also `.gz`, `.bz2`, `.xz` and `.zst`), 7z and rar archives, and single `.gz`, `.bz2`, `.xz` and `.zst` files. The result is a folder named after the archive, inside `to` or next to the archive. An archive that holds one folder is not nested a second time. An existing folder is never replaced or merged. Password-protected archives are not supported.

The short form gives `to`: `{ extract = "~/Unpacked" }`. With `original = "trash"` or `"delete"`, nothing may follow `extract`.

While rocas watches, a rule does not unpack the archives that it found inside an archive it unpacked.

```toml
[[rules]]
name = "Zips"
patterns = ["*.zip"]
actions = [{ extract = {} }]
```

## Download

`download` reads `http` and `https` links from the file and fetches them. The file is a `.url`, `.webloc` or `.desktop` link, or a text file with up to 100 links, one per line. Lines that start with `#` are ignored. If some links fail, rocas keeps the other downloads and the link file.

| Option | Default | Effect |
| ------ | ------- | ------ |
| `to` | `download.folder` | Folder for the downloads |
| `via` | `"auto"` | `"auto"` uses curl for a link to a file and yt-dlp for other links. `"curl"` and `"yt-dlp"` force one |
| `audio_only` | `false` | Fetch only the sound of a video. For a direct link to a video file, rocas saves the sound as `.m4a`, which needs ffmpeg |
| `original` | `"keep"` | What happens to the link file |

The short form gives `to`: `{ download = "~/Videos" }`. With no options, write `{ download = {} }`.

```toml
[[rules]]
name = "Video links"
kinds = ["link"]
actions = [{ download = { to = "~/Videos", original = "trash" } }]
```

## Run

`run` adds any program to a rule. rocas starts it without a shell, so pipes and `>` are passed on as they are. `~` works in the program name, not in its arguments. rocas cannot protect a file that the program changes itself.

| Option | Default | Effect |
| ------ | ------- | ------ |
| `command` | required | Program and arguments. Placeholders work in each |
| `output` | none | File name the program creates in its working folder |
| `timeout` | `tools.timeout` | Stop the program after this long |
| `original` | `"keep"` | What happens to the input when `output` is set |

The program starts in an empty temporary folder. Only the `output` file is kept from it. The environment variables `ROCAS_FILE`, `ROCAS_DIR` and `ROCAS_NAME` hold the file's path, folder and name. An exit code other than 0 fails the rule.

```toml
[[rules]]
name = "Office files to PDF"
patterns = ["*.docx", "*.odt"]
actions = [{ run = { command = ["soffice", "--headless", "--convert-to", "pdf", "{path}"], output = "{stem}.pdf" } }]
destination = "~/Documents"

[[rules]]
name = "Web-sized pictures (ImageMagick 7)"
folders = ["~/Downloads/Web"]
kinds = ["image"]
actions = [{ run = { command = ["magick", "{path}", "-resize", "1600x1600>", "{stem}.jpg"], output = "{stem}.jpg" } }]
destination = "~/Pictures/Web"

[[rules]]
name = "Remove photo metadata"
folders = ["~/Downloads/Clean"]
kinds = ["image"]
actions = [{ run = { command = ["exiftool", "-all=", "-o", "{name}", "{path}"], output = "{name}", original = "trash" } }]
destination = "~/Pictures/Clean"

[[rules]]
name = "My script"
patterns = ["*.csv"]
actions = [{ run = { command = ["python", "/home/me/bin/import.py", "{path}"], timeout = "5m" } }]
destination = "~/Documents/Imported"
```

A program that is not on `PATH` needs its full path, such as `'C:\Program Files\LibreOffice\program\soffice.exe'`.

## Safety

- rocas trashes or deletes an original only if the file did not change while the rule ran and the result is complete. Otherwise it keeps the original and logs a warning.
- A conversion keeps the original if it loses something you did not ask to drop, such as frames, a sound track, or part of a damaged file. [Convert](#convert) lists the cases.
- A file that is still being written after `max_wait_secs` is handled, but never trashed or deleted.
- If a program started by `run` edits the file in place, that counts as a change. A later `delete` or `trash` does not remove the file.
- A failed rule removes no original. A `move`, `copy` or `extract` that finished before the failure stays done.
- Results appear only when they are complete.
- Originals are kept unless the rule moves, renames, trashes or deletes them, or sets `original`.
- Nothing is overwritten by default.
- While rocas watches, each rule handles a file once until the file changes. `rocas apply` does not check that history.
- A failed rule is not tried again until the file changes or rocas restarts. A file that another program has open is retried.
- A new file is handled after its size and change time stay the same for `settle_ms`. Partial downloads and lock files on the `ignore` list are never handled.
