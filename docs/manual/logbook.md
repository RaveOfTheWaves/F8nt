# Logbook

Press `L` in any pane, or run `:log`, to view your log. The bottom bar shows `L:Log`.

The screen has two lists (`Tab` switches between them):

- **Logbooks**: the active log first, then previous ones, newest first, each with its QSO count. The line underneath gives the selected file's location.
- **QSOs** of the selected log, newest first: date and time (UTC), call, band, mode, report sent and received, and, on wider screens, grid and state or country.

| Key | Action |
|-----|--------|
| `Tab` | Switch between the two lists |
| `j`/`k`, arrows, `g`/`G` | Move |
| `r` | Rename the selected log |
| `n` | Start a new log |
| `H` | Halt TX |
| `L` / `Esc` / `q` | Close |

While typing a name, `Enter` confirms, `Esc` cancels and `Ctrl-U` clears it.

## Renaming

The suggested name starts with the date the log was created, for example `2026-12-23-f8nt`. That date is the earlier of the file's creation date and its first QSO. The `.adi` extension is kept, the file stays in its folder, and an existing file is never overwritten.

## Starting a new log

`n` (or `:log new`) suggests today's date, for example `2026-12-25-f8nt`. The current log moves into a `logbooks/` folder next to it, with its creation date at the front of its name, and new contacts go into the new file. A log with no QSOs can't be rotated.

Stations you have already worked today still count as worked, and uploads still waiting for QRZ move with the active log.

## Where previous logs are

`logbooks.json`, next to the active log, records each previous log and its last known location. If you move or delete one outside F8nt, it stays in the list marked `MISSING`, with that location and its QSO count.

## The config file

Renaming or rotating the active log saves the new path to your config file straight away. If you start F8nt with `--adif`, that path wins at the next start.

[← Manual index](README.md)
