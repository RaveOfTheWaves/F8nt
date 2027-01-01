# F8nt — Standalone Rust FT8/FT4 TUI Transceiver

**F8nt** (*FT8 + faint signals*, binary `f8nt`) is a standalone, terminal-based FT8/FT4 transceiver written in Rust (`ratatui` + `ft8-engine`) with an integrated **FT8 Call Queue**, **TCI-first** SDR control, **Hamlib `rigctld` + local soundcard** support, live **TX power & SWR telemetry**, persistent configuration with a **first-run Quick Start wizard**, and a built-in **RF simulator** for offline testing.

> **Rules of Use:** Stay attended at the radio. The FT8 Call Queue defaults to **DISARMED** and requires explicit operator action to arm or enable TX. Press `H` (or `Esc`) at any time to immediately halt TX.

<p align="center">
  <img src="docs/images/f8nt-screenshot.png" alt="F8nt TUI: Band Activity, Active QSO &amp; TX Sequencer, FT8 Call Queue with sort/remove options, Recent CQs, event log, and live TX power/SWR telemetry" width="800">
  <br>
  <em>F8nt running on 20 m FT8 with a FlexRadio: live Band Activity, the call queue (sorted, with SNR and distance), Recent CQs with POTA/DX tags, and TX power/SWR safety limits in the top bar.</em>
</p>

---

## Features

- **FT8 and FT4, standalone**: real-time UTC slot clock, background decoder, TX waveform generator, and a live waterfall with RX/TX markers and a recommended clear TX frequency.
- **Automatic QSO sequencer**: WSJT-X-style `Tx1`–`Tx6` with Auto-Seq, Hold TX Freq, even/odd slot handling (a new CQ starts on Even, or Odd with `:cq-slot odd`), and automatic ADIF logging. A green banner and screen flash confirm every logged QSO, and the bottom-right counter shows the session total and how many are on the current band, counted separately for each callsign you operate as.
- **Call queue**: per-band/mode queues, callback pickup, the queue is called **top-down in the order shown** (press `s` to pick the sort, which sets the priority: times called, signal, distance, last heard, stations calling CQ or finishing a QSO, random, or the **Lever** sort, which ranks CQ directives such as `DX` or `POTA` by the weights you set with `:lever DX 50`; the **Wanted** sort puts stations new for an award on the band first ([details](docs/manual/call-queue.md#wanted-awards)); a second sort can order the ties, as in [`Final+Far`](docs/manual/call-queue.md#combining-two-sorts)), and auto-removal by call count or time since last heard. A **single-band** view (`b`) shows only the current band and mode and drops the tags to save room.
- **Pounce and Hunt modes**: the armed queue works in one of two modes, toggled with `P`, `:queue-mode pounce|hunt` or `--queue-mode` (saved by `:save`). **Pounce** (default) replies only when a fresh CQ from a queued station is heard. **Hunt** also keeps calling queued stations that are still on the roster, working down the queue without waiting for a new CQ. In hunt the Recent CQs pane becomes **Heard** and lists every station decoded transmitting, not just CQs; switching mode clears the roster so it rebuilds fresh. Stations never heard on the current band and mode are skipped. A `[HUNT]` pill shows in the top bar. See [Call queue](docs/manual/call-queue.md).
- **Band Activity stays current**: highlight an older line and the view holds while you read, then returns to the newest when you leave the pane or after 60 seconds without a key press.
- **Clean band changes**: switching bands (`:band`, `:freq` or the radio's dial) clears Band Activity, the waterfall, Recent CQs / Heard, the answering machine and any QSO in progress, and turns TX off until you press `T`. The queue is cleared too, except entries added for the new band; the logbook is untouched.
- **Phone-friendly slim view**: terminals narrower than 80 columns (a phone in portrait) switch automatically to a stacked layout with the Active QSO block and footer always visible, Band Activity on the left and the queue stacked over Recent CQs on the right. Force it on any screen with `V`, `:view slim` or `--view slim`; see [Getting started](docs/manual/getting-started.md#phone--narrow-terminals-slim-view).
- **Band Activity**: highlights the station you're working; `→` adds the caller to the queue and `←` adds the station they were calling; `g`/`G` jump to top/bottom, `X X` clears the pane.
- **Heard Me** (opt-in): press `B` for a live list and world map of every station reporting your signal, from the PSK Reporter MQTT feed; band summary shows which bands are open to you. Sends your callsign to the public feed, so it is off until you enable it (`o` on that screen or `:heard on`). See [Heard Me](docs/manual/heard-me.md).
- **Answering machine**: stations that call you while you're busy or locked out are parked in a `☎ Answering Machine` pane and take priority over the call queue (most recent caller first). If F8nt is calling a queued station that hasn't answered, it leaves that call after the current turn to answer the caller; a QSO already under way is finished first. A caller who doesn't reply within your TX turn limit stays listed as `tried` and is answered again when they call back; anyone silent for 5 minutes is dropped. `Enter` answers one now, `W` or `:am on|off|clear` controls it, the top bar shows `[AM]`/`[AM OFF]`, and `:save` remembers on/off. The pane appears only while someone is waiting, and in the slim view it sits beside the Active QSO block. A station that calls again within 10 minutes of being logged is [answered again without a second log entry](docs/manual/call-queue.md#stations-calling-again), and in Run mode `→` on a decode [adds the station by hand](docs/manual/call-queue.md#adding-a-station-by-hand), marked `B4` if already worked that day.
- **Two rigs**: `scripts/f8nt-center` runs two F8nt sessions from one screen, with one key to halt both. See [Command center](docs/manual/command-center.md).
- **Collapsible panes**: `z` folds the focused pane to a one-line bar and `Z` opens all, which helps on a phone.
- **Run mode (activators)**: `O` or `:run` calls `CQ POTA` on a held TX frequency, works each answer and the answering machine, then returns to CQ. In a pileup it still [sends a CQ at intervals](docs/manual/call-queue.md#cq-during-a-pileup) (every 5 QSOs or 10 minutes, `:cq-every`). It has a status line, an operator watchdog that finishes the contact in progress before it stops TX, a selectable pileup order (`o` in the answering machine) and size, and an activation form (`:act`) that starts a new activation or continues an earlier one, with a separate log for each POTA activation or [special event](docs/manual/call-queue.md#special-events), including 1x1 calls and stroke calls such as `W1AW/0KS`. See [Run mode](docs/manual/call-queue.md#run-mode-activating).
- **Where they are**: the call queue and the Recent CQs / Heard pane show each station's US state, or a three-letter country code outside the US, worked out on your computer from the grid square ([details](docs/manual/call-queue.md#state-or-country)).
- **Recent CQs**: see CQ directives at a glance, hide stations already logged today (UTC day), and add or remove them from the queue with `→` / `←`. `a` opens the manual add dialog from any pane, and `Enter` calls the highlighted station immediately.
- **Built-in manual**: press `i` (or `:manual WORD`) for the whole manual full screen, with contents and search, offline and readable on a phone. See [In-app manual](docs/manual/keybindings.md#in-app-manual).
- **Command history**: in the `:` command bar, `↑` brings back earlier commands (10 by default, `:cmd-history N`). Commands that set the QRZ key are never logged or kept.
- **Logbook**: press `L` to see your logged QSOs, rename the log (suggested name prefixed with the date it was created) or start a new one. Previous logs move to `logbooks/`, and F8nt records where each was last put. See [Logbook](docs/manual/logbook.md).
- **Metric or imperial**: press `U` (or `:units`, `--units`) to show distances in kilometres or miles; `:save` keeps the choice.
- **Radio backends**: TCI (ExpertSDR3 / SunSDR2 / Thetis), native FlexRadio SmartSDR, Hamlib `rigctld` + soundcard, direct soundcard with VOX, and a built-in RF simulator.
- **Step adjustments**: `:power +`/`-` (and the `-`/`+` keys) change drive by a configurable step (`:power-step`, default 5%), and `:swr +`/`-` moves the SWR limit by a decimal step (`:swr-step`, default 0.1; `2` = 0.2, `02` = 0.02). Both are saved in the config.
- **TX safety**: live power and SWR telemetry with configurable limits (35 W and 2.0 SWR by default). A brief meter spike is only logged; power has to stay over the limit for a second (far over is acted on at once). On an overage F8nt first cuts the drive by 5% and retries, up to three times (15% in total). If it is still over, or the drive level isn't known, it aborts and locks out TX with a full-screen **TX SAFETY TRIP** pop-up and a terminal bell. A halt stays in force until you resume, F8nt will not transmit out of band, and it unkeys the radio if a transmission stalls or overruns ([details](docs/manual/safety.md)).
- **Radio health**: on FlexRadio and TCI radios, PA temperature and supply voltage show in the header. An optional temperature limit (`:temp 70`, off by default) locks out TX if the PA runs hot ([details](docs/manual/safety.md#temperature-limit)).
- **No runaway repeats**: `RR73`/`73` is sent at most three times, and a station F8nt has given up on twice is not auto-answered for 10 minutes. Refused or cut-off transmissions are never counted or logged.
- **Integrations**: ADIF log, background QRZ Logbook upload with retries, and opt-in PSK Reporter spotting and [Heard Me](docs/manual/heard-me.md) (see [Integrations](#integrations)).
- **Persistent config**: first-run Quick Start wizard, saved preferences, and restored queue state.

---

## How the queue picks stations

The Call Queue is called **top-down in the order the pane shows it**: the sort (press `s`) is the priority, including `7:Lever` for CQ-directive weights such as `:lever DX 50`. Full details are in the [call queue manual](docs/manual/call-queue.md#priority-and-sorting-at-a-glance).

```mermaid
flowchart TD
    A([Sequencer free, queue armed]) --> L{TX locked out?}
    L -- yes --> Z([Do nothing])
    L -- no --> AM{Answering machine has a caller?}
    AM -- yes --> ANS([Answer that caller first])
    AM -- no --> BUSY{In a QSO?}
    BUSY -- yes --> Z
    BUSY -- no --> ORD

    subgraph ORD [1. Build the calling order]
        direction TB
        S1["All queues, ordered by the active sort<br/>0 Manual, 1 Called up, 2 Called down,<br/>3 Loud, 4 Soft, 5 Near, 6 Far,<br/>7 Lever = lever weight, highest first,<br/>8 Recent, 9 Oldest,<br/>f Final = CQ or QSO wrapping up, r Random"] --> S2["Keep entries whose queue matches<br/>the current band and mode"]
        S2 --> S3["Rank = position in that list<br/>top row = rank 1"]
    end

    ORD --> CAND

    subgraph CAND [2. Find eligible stations]
        direction TB
        C1["Each station in Recent CQs or Heard"] --> C2{"Right band and mode,<br/>not worked today<br/>unless call-b4,<br/>not in skip cooldown?"}
        C2 -- no --> C3([Ignore])
        C2 -- yes --> C4{"Heard in the last 45 s?"}
        C4 -- no --> C5{"Hunt mode and<br/>queued?"}
        C5 -- no --> C3
        C5 -- yes --> C6([Eligible])
        C4 -- yes --> C7{"Queued, or Lever sort with<br/>lever-unqueued on and a match?"}
        C7 -- no --> C3
        C7 -- yes --> C6
    end

    CAND --> TPICK(["Call the eligible station<br/>highest in the queue, rank 1 first"])

    TPICK --> GO
    GO(["Send Tx1 and count the attempt"])
```

---

## Quick Start

```bash
cargo build --release
./target/release/f8nt            # first run opens the Quick Start wizard
```

The wizard saves your callsign, grid, radio and defaults to `~/.config/f8nt/config.json`; after that, just run `f8nt`. Re-run it any time with `f8nt --setup`.

No radio handy? Try everything against the built-in simulator:

```bash
cargo run --release -- --call W1AW --grid FN31 --radio sim --band 20m --mode ft8
```

Connecting a real radio takes one flag (`--radio tci | flex | hamlib | audio`); see [radio setup](docs/manual/radio-setup.md).

Inside the TUI, press `?` for the key list, `:` for the command bar, and `H` or `Esc` to halt transmission immediately.

### Quick keys

| Key | Action |
|-----|--------|
| `?` / `:` | Help overlay / command bar |
| `Tab` / `Shift-Tab` | Cycle panes |
| `Enter` | Call the highlighted station |
| `→` / `←` | Add / remove from the queue (Recent CQs); add caller / target (Band Activity) |
| `a` / `+` | Manual add dialog / add all Recent CQs to the queue |
| `A` | Arm / disarm the call queue |
| `s` | Sort window: pick the queue sort, which is the calling order (`Tab` adds a second sort) |
| `b` | Queue pane: single band (current band/mode only, no `[band/mode]` tags) / multi band |
| `0`–`9` | Queue pane: pick a sort directly (`7` = Lever, `8` = Recent, `9` = Oldest); Final and Random are `f` and `r` in the sort window |
| `P` | Queue mode: **pounce** (reply on a fresh CQ) / **hunt** (keep calling queued stations) |
| `T` | Enable / disable TX |
| `H` / `Esc` | **Halt TX** immediately (`H` also disarms the queue) |
| `C` | Call CQ |
| `S` | Skip the current queue target |
| `B` | Heard Me: who is hearing you, list + map |
| `O` | Run mode on / off (`O:Op` in the bottom bar) |
| `i` | Full manual (`?` is the one-page help) |
| `L` | Logbook: view, rename, start a new one |
| `W` | Answering machine on / off |
| `U` | Distances in km / miles |
| `V` | Layout: auto / slim / full |
| `F` | Show / hide the per-pane helper footers |

Every key and command is listed in the [keybindings](docs/manual/keybindings.md) and [commands](docs/manual/commands.md) references.

---

## Integrations

**QRZ Logbook** (optional): paste your QRZ Logbook API key and each logged QSO uploads in the background.

```text
:qrz-key YOUR-KEY     # then :save      (or start with --qrz-api-key)
```

Special event contacts are kept in their event log and not uploaded unless you turn on `:event-upload` ([details](docs/manual/call-queue.md#special-events)). Failed uploads are retried and survive a restart. If QRZ refuses the key, they are held until you set a new one.

The key is stored in plain text in `~/.config/f8nt/config.json` (mode `0600`, git-ignored). Never commit or share that file.

**PSK Reporter** (optional, **off by default**): reports the stations you decode to [pskreporter.info](https://pskreporter.info).

```text
:psk on               # then :save      (or start with --psk-reporter)
```

This publishes your callsign and grid, plus what you hear, to a public service. Spots are sent as IPFIX over UDP and have been confirmed working against the live PSK Reporter server.

Details: [Logging and integrations](docs/manual/integrations.md).

---

## Documentation

The full manual lives in [`docs/manual/`](docs/manual/README.md):

| Page | What's in it |
|------|--------------|
| [Getting started](docs/manual/getting-started.md) | Build, first-run wizard, config and log file locations |
| [Radio setup](docs/manual/radio-setup.md) | TCI, FlexRadio, Hamlib, direct soundcard (VOX), simulator |
| [Heard Me](docs/manual/heard-me.md) | Live list and map of who is hearing you (PSK Reporter MQTT, opt-in) |
| [Call queue](docs/manual/call-queue.md) | Queues, sorting and levers, auto-removal, Recent CQs, [answering machine](docs/manual/call-queue.md#answering-machine), watchdogs |
| [Keybindings](docs/manual/keybindings.md) | Every key, by pane |
| [Command bar](docs/manual/commands.md) | Every `:` command |
| [CLI reference](docs/manual/cli-reference.md) | Every command-line flag |
| [Logbook](docs/manual/logbook.md) | View, rename and rotate your logs; record of previous ones |
| [TX safety and telemetry](docs/manual/safety.md) | Power/SWR/temperature limits, lockout, live meters |
| [Logging and integrations](docs/manual/integrations.md) | ADIF, QRZ Logbook, PSK Reporter |
| [FlexRadio API notes](docs/FLEXRADIO-API.md) | SmartSDR protocol details |

Contributors and agents working on the code should start with [`ORIENTATION.md`](ORIENTATION.md).

---

## Build & Test

```bash
cargo test              # unit + integration tests, including Ratatui TestBackend UI tests
cargo build --release   # optimized binary at target/release/f8nt
```
