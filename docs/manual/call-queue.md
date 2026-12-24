# FT8 Call Queue

The call queue lets F8nt reply to the stations you want, hands-off, while you stay at the radio. It starts **disarmed**: nothing transmits until you arm it (`A`) and enable TX (`T`).

## How it picks stations

- **Per band / per mode queues**: `20M/FT8`, `40M/FT8`, `20M/FT4`, or the wildcard `ANY/ANY`. Add with `a` (manual dialog), the arrow keys in Recent CQs / Band Activity, or `:add CALL [--band B] [--mode M] [note]`.
- **CQ priority levers**: weight CQ directives, for example `:lever DX 50` or `:lever POTA 30`. Higher scores are called first.
- **Callback pickup**: if a station answers your call, F8nt stays with it until the QSO is logged.
- **Auto-pick** scores fresh CQs on the current band and mode that match a queued call or lever. Stations already worked today on that band are skipped unless `--call-b4` is set.

## What the pane shows

Each row: `[band/mode] CALL (note) [calls] SNR distance`. The calls count `[n]` is how many times you've called that station. SNR and grid come from the last time F8nt decoded it; distance is measured from your `--grid`.

The bottom rows show the sort options (active one highlighted), the removal rules, and the remove/clear keys.

## Sorting

Press `0`–`6` in the pane, or use `:sort <name>`:

| Key | Sort |
|-----|------|
| `0` | Manual (insertion order) |
| `1` / `2` | Times called, fewest / most first |
| `3` / `4` | Last SNR, loudest / softest first |
| `5` / `6` | Distance, nearest / farthest first |

Stations with no known SNR or grid always sort last. Sorting changes the display and selection order only; it does not change which station the armed queue calls next.

## Removing entries

- **By hand**: `x` or `Delete` removes the highlighted entry; `X` twice clears the queue; `:del CALL` and `:clear [BAND/MODE]` also work.
- **After N calls** (`m`, `:queue-max-calls N`, `--queue-max-calls`): a station is removed once you've called it N times without a QSO.
- **If unheard** (`t`, `:queue-expire SEC`, `--queue-expire`): a station is removed if F8nt hasn't decoded anything from it for that long.
- The active target is never removed mid-attempt, and every automatic removal is written to the event log.
- A station is removed automatically when you log a QSO with it.

## Recent CQs pane

Lists the CQs heard recently on this band and mode, newest first. The columns are call, **CQ directive** (POTA, DX, SOTA…), grid, SNR, audio frequency and age. Markers: `[Q]` already in your queue, `[B4]` already logged today.

- `Right` adds the highlighted CQ to the queue; `Left` removes it. `a` opens the manual add dialog.
- `Enter` calls the highlighted station immediately.
- `h` hides stations already logged today. "Today" is the UTC day and resets at 00:00 UTC.
- `[` / `]` change how long CQs stay in the list (also `:cq-ttl SEC`, `--cq-ttl`).

## Watchdogs

- **TX turns** (`--tx-turns`, `n` key): max transmissions per QSO step before F8nt gives up and moves on.
- **Silence timeout** (`--silence-timeout`): drops the active station if nothing is heard from it for this long.
- A skipped or timed-out station gets a short cooldown before it can be picked again.

## Persistence

Queues, levers, worked-before history, and each entry's last SNR, grid and last-heard time are saved to the queue state file (`--state-file`) and restored on start.

[← Manual index](README.md)
