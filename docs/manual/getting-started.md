# Getting started

## Build

```bash
cargo build --release      # binary at target/release/f8nt
cargo test                 # unit and integration tests, including UI render tests
```

## First run and the config file

Launch `f8nt` with no flags. If no config exists yet, an interactive 4-step **Quick Start** wizard asks for your callsign, grid square, radio backend (TCI / Flex / Hamlib / Direct soundcard VOX / Sim), RF power %, TX audio gain, default mode and band, and whether to auto-arm.

After that, just run `f8nt` with no arguments. Your saved preferences load automatically, and runtime changes (power, band, mode, TX gain, watchdogs, sort order, limits) are kept on exit or immediately with `:save`. Any explicit CLI flag overrides the saved value for that run.

```bash
f8nt                # normal launch (wizard on the very first run)
f8nt --setup        # re-run the wizard to change saved preferences
f8nt --no-setup     # skip the first-run wizard
```

## Where files live

| File | Default location |
|------|------------------|
| Event log (everything in the TUI Event Log, plus incoming messages addressed to you; UTC timestamps; rotates at 5 MB to `.1`) | `~/.config/f8nt/f8nt-events.log` |
| Settings (may contain your QRZ key) | `~/.config/f8nt/config.json` |
| QSO log (ADIF) | `~/.config/f8nt/f8nt.adi` |
| Queue state | `~/.config/f8nt/f8nt-queue-state.json` |
| Previous logs, and the record of them | `logbooks/` and `logbooks.json`, next to the ADIF log ([logbook](logbook.md)) |
| Pending QRZ uploads | next to the ADIF log, `f8nt.adi.qrz-pending.json` |

If the config, queue state or pending-upload file can't be read, F8nt keeps a copy with `.bad` added to its name. An unreadable config is not overwritten on exit.

Override with `--config`, `--adif` and `--state-file`. Settings changes made in the TUI are only written when you run `:save` (or on exit for the basic preferences).

## Changing code vs. settings

F8nt is a compiled program: code changes need a rebuild and restart. Settings typed in the command bar take effect immediately, and `:save` makes them survive a restart. Editing `config.json` by hand only takes effect at the next launch.

## Operating basics

1. Pick your radio ([radio setup](radio-setup.md)).
2. Watch **Band Activity**, and `Enter` on a decode or Recent CQ to call it.
3. Or build a [call queue](call-queue.md), arm it (`A`), and enable TX (`T`). The queue is called top-down in the order the pane shows; see the [priority and sorting diagram](call-queue.md#priority-and-sorting-at-a-glance).
4. Choose how the armed queue calls with `P` (or `:queue-mode pounce|hunt`):
   - **Pounce** (default): reply only when a fresh CQ from a queued station is heard.
   - **Hunt**: keep calling queued stations still on the roster, working down the queue without waiting for a new CQ. Recent CQs becomes a general **Heard** list, and switching mode clears it to rebuild fresh. A `[HUNT]` pill shows in the top bar. Stations never heard on the current band and mode are skipped; see [Pounce / Hunt modes](call-queue.md#how-it-picks-stations).
5. `H` or `Esc` halts transmission immediately, and it [stays halted](safety.md#halting) until you resume. Stay attended at the radio.

The most-used keys are collected in [Quick keys](keybindings.md#quick-keys).

[← Manual index](README.md)

## Phone / narrow terminals (slim view)

When the terminal is narrower than 80 columns (for example a phone in portrait), F8nt switches automatically to a stacked layout:

- a compact status header (call, dial, band, mode, TX/ARMED pills, power/SWR limits) and the slot timer;
- a one-row waterfall strip with the RX `▼`, TX `▲` and clear-frequency `◇` markers;
- the **Active QSO & TX** block, always visible;
- when someone is calling you while you are busy, the **Answering Machine** pane appears to the right of the Active QSO block (compact rows: call, SNR, call count, age);
- below that, Band Activity on the left (just `mm:ss` and the message) with the Call Queue stacked over Recent CQs (no grid column) on the right; `Tab` / `Shift-Tab` still move focus between all panes;
- a short Event Log when the screen is tall enough, and the main footer, always.

`F` hides the pane helper footers to give the lists more rows. Widen the terminal past 80 columns to get the full two-column view.

**Force a layout:** press `V` (or run `:view slim`, `:view full`, `:view auto`) to cycle between automatic, forced slim and forced full, or start with `--view slim`. `:save` remembers the choice.
