# Upgrade from an older version

## From 2.x

Your config file keeps working. These things behave differently:

- Patterns ignore case.
- `rename_timeout_ms` is ignored. Remove it.
- A relative `destination` starts at the folder of the file.
- `{` and `}` in a `destination` mark [placeholders](rules.md#placeholders) now. Write `{{` and `}}` for literal braces. An unknown name in braces, such as `{inbox}`, is an error.
- Symlinked folders below a watched folder are no longer followed.
- A second rocas with the same state folder does not start.
- A missing watch folder is logged and no longer stops rocas.
- On Windows, `--version` and `--setup` work in a shell again.
- `rocas --boot` recognizes the login entry that 2.x wrote. If that entry is on, the first `rocas --boot` after the upgrade turns it off.
- On Windows, the 2.x login entry for a path with a space never worked. To repair it, run `rocas --boot` once.

## From 1.x

- `rocas boot` is now `rocas --boot`.
- A file that already exists is no longer overwritten. Set `on_conflict = "overwrite"` for the old behavior.
- `interval_millis` applies only with `poll = true`.
