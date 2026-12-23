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

- **Standalone FT8 & FT4 DSP**: Built-in real-time UTC slot clock, background FT8/FT4 decoder, TX waveform generator, and live FFT waterfall (`200–3000 Hz`, 72 bins) with RX (`▼`) and TX (`▲`) frequency markers.
- **Automatic QSO Sequencer (`Tx1`–`Tx6`)**: Standard WSJT-X-style 6-slot TX sequencer with Auto-Seq, Hold TX Freq, Even/Odd parity management, and automatic ADIF QSO logging.
- **FT8 Call Queue**:
  - **Per-band / per-mode queues** (`20M/FT8`, `40M/FT8`, `20M/FT4`, or wildcard `ANY/ANY`).
  - **CQ priority levers** (weighted CQ directives such as `DX=50`, `POTA=30`).
  - **Callback pickup**: Automatically stays with a station that answers your call until logged.
  - **Watchdogs**: Configurable TX-turn limit (`--tx-turns`) and silence timeout (`--silence-timeout`) with skip cooldowns.
  - **Worked-before (`[B4]`)**: Loads and appends standard ADIF logs (`--adif`) and tracks once-per-UTC-day worked-before marks per band.
  - **State persistence**: Automatically saves and restores queues, levers, and worked-before history (`--state-file`).
- **Four Modular Radio Protocol Crates** (`crates/f8nt-radio` core trait + independent driver crates):
  1. **TCI (default)** (`crates/f8nt-radio-tci`): WebSocket CAT + RX/TX audio stream for ExpertSDR3 / SunSDR2 / Thetis (`ws://127.0.0.1:50001`).
  2. **FlexRadio SmartSDR** (`crates/f8nt-radio-flex`): Native SmartSDR TCP/IP control + UDP 4992 discovery + VITA-49 DAX RX/TX audio (`24 kHz`) + live VITA-49 `FWDPWR`/`SWR` meters (no virtual audio cables or CAT drivers needed). See `docs/FLEXRADIO-API.md`.
  3. **Hamlib (`rigctld`) + Soundcard** (`crates/f8nt-radio-hamlib`): TCP CAT via `rigctld` (`127.0.0.1:4532`) paired with local `cpal` audio I/O; CAT PTT or `--vox` keying.
  4. **Direct Soundcard (VOX / Manual)** (`crates/f8nt-radio-audio`, `--radio audio` / `--radio vox`): no CAT; local soundcard in/out with radio-side VOX. Shared audio code lives in `crates/f8nt-audio`.
  4. **RF Simulator (`sim`)** (`crates/f8nt-radio-sim`): Synthesizes live FT8/FT4 CQs and responds to your calls with no radio hardware required.

---

## Quick Start

### First-Run Setup Wizard & Config File

On first launch (`./target/release/f8nt` with no flags), if no config file exists yet at `~/.config/f8nt/config.json`, **f8nt** automatically opens an interactive 4-step **Quick Start** TUI wizard to configure and save your station callsign, grid square, radio backend (TCI / Flex / Hamlib / Direct Soundcard VOX / Sim), RF power %, TX audio gain, default mode/band, and auto-arm preference.

After that, just run `f8nt` with **no arguments** — all saved preferences load automatically, and runtime adjustments (power, band, mode, TX gain, watchdogs) are retained on exit (or immediately with `:save`). Any explicit CLI flag overrides the saved config for that run.

```bash
# First run (launches Quick Start wizard) or normal launch after setup
cargo run --release

# Re-run the Quick Start wizard anytime to update saved preferences
cargo run --release -- --setup
```

### 1. TCI (Default — ExpertSDR3 / SunSDR2 / Thetis)

Enable the TCI server in ExpertSDR3 / Thetis (default `ws://127.0.0.1:50001`), then launch:

```bash
cargo run --release -- \
  --call W1AW \
  --grid FN31 \
  --radio tci \
  --tci-url ws://127.0.0.1:50001 \
  --tci-trx 0 \
  --band 20m \
  --mode ft8
```

### 2. Hamlib (`rigctld` + Local Soundcard)

First list available audio input/output devices to find your rig's USB audio interface:

```bash
cargo run --release -- --list-audio
```

Start `rigctld` for your transceiver (e.g. `rigctld -m 3073 -r /dev/ttyUSB0 -s 19200`), then run `f8nt`:

```bash
cargo run --release -- \
  --call W1AW \
  --grid FN31 \
  --radio hamlib \
  --rigctld 127.0.0.1:4532 \
  --audio-in "USB Audio" \
  --audio-out "USB Audio" \
  --band 20m \
  --mode ft8
```

#### Hybrid `rigctld` CAT + soundcard with VOX keying

`rigctld` handles frequency, mode, S-meter and RF power while audio flows through the local soundcard. Add `--vox` to key TX via your radio's VOX (no `T 1`/`T 0` sent to `rigctld`), with an optional `--vox-lead-ms` lead-in tone (default `100`; `0` = none):

```bash
cargo run --release -- --radio hamlib --rigctld 127.0.0.1:4532 \
  --audio-in "USB Audio" --audio-out "USB Audio" --vox --vox-lead-ms 100
```

Without `--vox`, CAT PTT is used; if `rigctld` rejects PTT (rig with no CAT PTT), f8nt logs a warning and falls back to soundcard/VOX keying for that transmission instead of dropping the CAT connection.

### 3. Direct Soundcard (VOX / Manual, no CAT)

Connect your radio's audio in/out to a local soundcard and enable **VOX** on the radio. F8nt plays TX audio (preceded by a short VOX trigger lead-in) and the radio keys itself. Frequency/mode are tracked locally (band switching, per-band queues and ADIF logging still work); set the radio's dial yourself. `-`/`+` and `:power` scale the TX audio level (VOX/ALC drive).

```bash
cargo run --release -- --call W1AW --grid FN31 --radio audio \
  --audio-in "USB Audio" --audio-out "USB Audio" --vox-lead-ms 100 --band 20m
```

`--radio vox` is an alias for `--radio audio`.

### 4. Built-in RF Simulator (No Radio Hardware Needed)

Try the full decoder, waterfall, QSO sequencer, and call queue offline:

```bash
cargo run --release -- \
  --call W1AW \
  --grid FN31 \
  --radio sim \
  --band 20m \
  --mode ft8
```

---

## CLI Options

| Flag | Default | Description |
|------|---------|-------------|
| `--call <CALL>` | `N0CALL` | Your station callsign (e.g. `W1AW`) |
| `--grid <GRID>` | `EM00` | Your 4-character Maidenhead grid square (e.g. `FN31`) |
| `--radio <BACKEND>` | `tci` | Radio backend: `tci`, `flex`, `hamlib`, `audio` (alias `vox`), or `sim` |
| `--tci-url <URL>` | `ws://127.0.0.1:50001` | TCI WebSocket URL (`--radio tci`) |
| `--tci-trx <N>` | `0` | TCI transceiver index (`0` = RX1/TX1, `1` = RX2) |
| `--tci-sample-rate <HZ>` | `48000` | TCI audio sample rate (`12000`, `24000`, or `48000`) |
| `--flex-host <HOST\|auto>` | `auto` | FlexRadio IP/hostname, or `auto` for UDP 4992 discovery (`--radio flex`) |
| `--flex-port <PORT>` | `4992` | FlexRadio SmartSDR TCP port (`--radio flex`) |
| `--flex-slice <N>` | `0` | FlexRadio target slice index (`0` = Slice A) |
| `--flex-dax-ch <1..8>` | `1` | FlexRadio DAX audio channel (`1..=8`) |
| `--flex-client-id <UUID>` | *(none)* | Optional MultiFLEX GUI client UUID for `client bind` |
| `--flex-gui` | `false` | Always register as headless FlexRadio GUI client (`client gui`; auto-enabled if no slices exist) |
| `--rigctld <HOST:PORT>` | `127.0.0.1:4532` | Hamlib `rigctld` TCP address (`--radio hamlib`) |
| `--audio-in <SUBSTR>` | system default | Soundcard input device name substring (`--radio hamlib`/`audio`) |
| `--audio-out <SUBSTR>` | system default | Soundcard output device name substring (`--radio hamlib`/`audio`) |
| `--vox` | `false` | Key TX via radio VOX instead of CAT PTT (`--radio hamlib`) |
| `--vox-lead-ms <MS>` | `100` | VOX trigger lead-in before TX, `0` = none (`hamlib --vox`, `audio`) |
| `--list-audio` | `false` | List available local soundcard input/output devices and exit |
| `--mode <MODE>` | `ft8` | Initial digital mode: `ft8` or `ft4` |
| `--freq <HZ>` | *(from band/mode)* | Initial dial frequency in Hz (e.g. `14074000`); overrides `--band` |
| `--band <BAND>` | `20m` | Initial band preset (`160m`..`2m`) |
| `--tx-freq <HZ>` | `1500.0` | Initial TX audio offset in Hz (`200..2800`) |
| `--rx-freq <HZ>` | `1500.0` | Initial RX audio offset in Hz (`200..2800`) |
| `--tx-gain <GAIN>` | `0.5` | TX audio output gain (`0.05..1.0`) |
| `--power <PCT>` (alias `--drive`) | *(radio default)* | Initial radio RF power / drive level in percent (`0..100`) |
| `--depth <1\|2\|3>` | `2` | Decoder depth (`1` = fast, `2` = normal, `3` = deep) |
| `--state-file <PATH>` | `f8nt-queue-state.json` | Queue state JSON persistence path |
| `--adif <PATH>` | `f8nt.adi` | ADIF log file path (loaded for B4 + appended on QSO log) |
| `--max-tx-watts <W>` | `35` | Safety: abort TX and lock out if measured output exceeds W watts (`0` = off) |
| `--max-swr <X>` | `2.0` | Safety: abort TX and lock out if SWR exceeds X (`0` = off) |
| `--qrz-api-key <KEY>` (alias `--qrz-key`) | *(none)* | QRZ.com Logbook API key for automatic QSO upload on completion |
| `--psk-reporter` | off | Report heard stations to PSK Reporter (UDP/IPFIX, batched every ~2 min; needs `--call` and `--grid`) |
| `--bands <CSV>` | *(all)* | Optional comma-separated bands to watch (e.g. `20m,40m`) |
| `--modes <CSV>` | *(all)* | Optional comma-separated modes to watch (e.g. `FT8,FT4`) |
| `--call-b4` | `false` | Allow calling stations already worked today on the same band |
| `--tx-turns <N>` (alias `--max-attempts`) | `3` | Max TX attempts per QSO step before halting/moving on (`0` = off) |
| `--silence-timeout <SEC>` | `90` | Silence watchdog seconds before rotating active station (`0` = off) |
| `--cq-ttl <SEC>` | `600` | Recent CQ TTL in seconds (`0` = never expire) |
| `--arm` | `false` | Start with the FT8 call queue armed |
| `--invert-band-activity` | `false` | Show oldest decodes at top of Band Activity (default is newest on top) |
| `--config <PATH>` | `~/.config/f8nt/config.json` | Persistent JSON config file path |
| `--setup` | `false` | Run the interactive Quick Start wizard and save preferences |
| `--no-setup` | `false` | Skip automatic first-run Quick Start wizard |

---

## Keybindings

Press `?` inside the TUI at any time to open the in-app help overlay.

| Key | Action |
|-----|--------|
| `Tab` / `Shift-Tab` | Cycle focus between **Band Activity**, **FT8 Call Queue**, **Recent CQs**, and **Active QSO & TX** |
| `Up`/`Down` or `k`/`j` | Move selection within the focused pane |
| `Enter` | Call selected decode / Recent CQ / queued station, or select active TX slot (`Tx1`–`Tx6`) |
| `a` | Open **Add Call** modal (`Callsign`, `Note`, `Band`, `Mode`) prefilled from selection |
| `A` | Toggle FT8 Call Queue **ARMED** / **DISARMED** |
| `T` / `Space` | Toggle **TX Enable** |
| `H` | **Halt TX** immediately and disarm queue |
| `Esc` | **Halt TX** immediately and clear active target |
| `C` | Start calling **CQ** (`Tx6`) |
| `S` | **Skip** active queued target (sets cooldown and rotates) |
| `d` | **Drop** active QSO (returns to ARMED queue or back to CQ); when idle in Queue pane, removes selected entry (`Delete` always removes) |
| `[` / `K` and `]` / `J` | Move selected queue entry up / down in priority |
| `M` | Toggle digital mode (`FT8` / `FT4`) |
| `E` | Toggle TX slot parity (`EVEN` / `ODD`) |
| `f` | Toggle **Hold TX Freq** |
| `n` / `N` | Cycle max TX turns per QSO step (`1..5`, `Off`) |
| `<` / `>` | Nudge TX audio offset (`-50 Hz` / `+50 Hz`) |
| `r` / `R` | Jump TX audio offset to the recommended clearest frequency (`◇` on waterfall) |
| `-` / `+` | Step radio RF power / drive down or up by `5%` |
| `:` | Open bottom command bar |
| `?` | Toggle help overlay (`Esc`, `?`, or `q` closes) |
| `Q` / `Ctrl-C` | Cleanly drop PTT, save queue state, and quit |

---

## Command Bar (`:`) Reference

Press `:` to enter a command, `Enter` to run, `Esc` to cancel:

| Command | Description |
|---------|-------------|
| `:add <CALL> [--band B] [--mode M] [note]` | Add a callsign to a queue (defaults to `ANY/ANY` if omitted) |
| `:del <CALL>` (aliases `rm`, `remove`) | Remove a callsign from the queue |
| `:up <CALL>` / `:down <CALL>` | Move a queued callsign up or down in priority |
| `:clear [BAND/MODE]` | Clear one `BAND/MODE` queue, or all queues if omitted |
| `:lever <DIR> [WEIGHT]` | Set a CQ directive priority lever (default weight `100`, e.g. `:lever DX 50`) |
| `:unlever <DIR>` | Remove a CQ priority lever |
| `:arm` / `:disarm` | Arm or disarm automatic queue replies |
| `:halt` | Immediately abort TX and clear active target |
| `:drop` | Drop active QSO and return to ARMED queue or CQ mode |
| `:skip` | Skip the active queued station and rotate |
| `:cq [DIRECTIVE]` | Start calling CQ (optional directive, e.g. `:cq DX` or `:cq POTA`) |
| `:freq <Hz\|kHz\|MHz>` | QSY dial frequency (auto-detects MHz/kHz/Hz, e.g. `:freq 14.074` or `:freq 14074000`) |
| `:band <BAND>` | QSY to a band preset (e.g. `:band 40m`) |
| `:mode <ft8\|ft4>` | Switch digital mode (`ft8` or `ft4`) |
| `:tx-freq <HZ\|auto>` / `:rx-freq <HZ>` | Set TX or RX audio offset in Hz (`200..2800`), or `auto` for clear TX spot |
| `:clear-freq` (aliases `:rec-freq`, `:auto-tx`) | Jump TX audio offset to the recommended clearest frequency |
| `:invert-activity` (aliases `:flip-activity`, `:band-order`) | Flip Band Activity order (newest on top vs oldest on top) |
| `:tx-gain <GAIN>` | Set TX audio gain (`0.05..1.0`) |
| `:power [0..100]` (aliases `:drive`, `:pwr`) | Set radio RF power / drive % (or show current drive, TX watts, and SWR) |
| `:tx-turns <N>` (aliases `:max-attempts`, `:attempts`) | Set max TX attempts per QSO step before moving on (`0` = off) |
| `:silence-timeout <SEC>` | Set silence watchdog timeout in seconds (`0` = off) |
| `:cq-ttl <SEC>` | Set Recent CQ retention in seconds (`0` = never); keys `[` / `]` in the Recent CQs pane step 1m…1h/unlimited |
| `:qrz-key [KEY\|clear]` (aliases `:qrz-api-key`, `:qrz`) | Set, view (masked), or clear QRZ Logbook API key for auto-upload on QSO completion |
| `:psk [on\|off]` (alias `:pskreporter`) | Toggle PSK Reporter spotting of heard stations (`:save` to persist) |
| `:sort [manual\|called-low\|called-high\|loud\|soft\|near\|far]` | Sort the Call Queue pane (keys `0`–`6` when the Queue pane is focused); distance uses your `--grid` |
| `:queue-max-calls <N>` | Remove a queued call after N calls without a QSO (0 = never); key `m` cycles Off/1/2/3/5/10 in the Queue pane; `--queue-max-calls` |
| `:queue-expire <SEC>` | Remove a queued call not heard for SEC seconds (0 = never); key `t` cycles Off/5m/15m/30m/1h/2h/6h; `--queue-expire` |
| `:max-watts <W>` / `:max-swr <X>` | Set the TX safety limits (`0` = off; `:save` to persist) |
| `:safety [reset]` | Show limits/lockout; `reset` (or key `T`) clears a safety lockout |
| `:hide-logged [on\|off]` | Hide stations already logged today (UTC day, per band) from Recent CQs; key `h` in that pane; `--hide-logged` / saved by `:save` |
| `:save` | Save current preferences (call, power, band, mode, watchdogs) to config file |
| `:quit` (alias `exit`) | Exit `f8nt` |

---

## Build & Test

From `/home/trave/orca/workspaces/ft8-call-queue/cunner/f8nt` (or the `f8nt/` directory):

```bash
# Run all unit and integration tests (including Ratatui TestBackend UI tests)
cargo test

# Build optimized release binary
cargo build --release
```
