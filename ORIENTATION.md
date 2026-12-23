# F8nt — Orientation & Handoff Notes

Living document for coding sessions in **F8nt** (*FT8 + faint signals*).

## Project Origin & Scope

- **F8nt** (`https://github.com/RaveOfTheWaves/F8nt`, binary `f8nt`, GPL-3.0-only) is a standalone Rust TUI FT8/FT4 transceiver with built-in decoding, GFSK transmitting, live FFT waterfall, automatic QSO sequencing, ADIF logging, and an integrated FT8 Call Queue.
- Split out from `ft8-call-queue` (`RaveOfTheWaves/ft8-call-queue`), which remains focused on the Python WSJT-X / JTDX UDP companion queuer.

## Cargo Workspace Architecture

```
.
├── Cargo.toml                  # Workspace root + `f8nt` binary crate
├── README.md                   # Project overview, screenshot, quick start, docs index
├── docs/
│   ├── manual/                 # User manual: getting started, radio setup, call queue,
│   │                           #   keybindings, commands, CLI flags, safety, integrations
│   ├── images/                 # README screenshots
│   └── FLEXRADIO-API.md        # Complete FlexRadio SmartSDR TCP + VITA-49 spec
├── src/
│   ├── main.rs                 # Entry point: config load, Quick Start wizard, TUI loop
│   ├── lib.rs                  # Crate root
│   ├── config.rs               # Clap CLI + CliOverrides (CLI always overrides config)
│   ├── settings.rs             # Persistent ~/.config/f8nt/config.json (UserSettings)
│   ├── quickstart.rs           # 4-step interactive first-run Quick Start TUI wizard
│   ├── app.rs                  # App controller, TX trigger, keybindings, `:` commands
│   ├── ui.rs                   # Ratatui dashboard + live TX power/SWR meters + modals
│   ├── view.rs                 # Immutable UiSnapshot view model decoupling app & ui
│   ├── dsp.rs                  # UTC slot clock, background FT8/FT4 decoder, FFT waterfall
│   ├── qso.rs                  # FT8/FT4 message parser + Tx1–Tx6 auto-sequencer
│   ├── queue.rs                # Per-band/mode queues, levers, callbacks, watchdogs
│   ├── adif.rs                 # ADIF 3.1.4 logger + worked-before loader
│   ├── band.rs                 # HF/VHF band & FT8/FT4 dial frequency table
│   └── radio.rs                # Thin facade mapping Config -> RadioDriver / RadioRegistry
├── tests/
│   └── integration.rs          # End-to-end command, sim, queue->QSO->ADIF, config tests
└── crates/
    ├── ft8-codec/              # Safe wrapper around `ft8-engine` 0.5 (FT8 + FT4)
    ├── f8nt-radio/             # Zero-protocol-dep core trait (RadioDriver, RadioRegistry, RadioState/Command/Event/Handle)
    ├── f8nt-audio/             # Shared `cpal` soundcard I/O + VOX lead-in generator
    ├── f8nt-radio-tci/         # Expert Electronics TCI WebSocket CAT + RX/TX audio + TX_CHRONO + tx_sensors/drive
    ├── f8nt-radio-flex/        # FlexRadio SmartSDR TCP + UDP 4992 discovery + VITA-49 DAX audio & FWDPWR/SWR meters
    ├── f8nt-radio-hamlib/      # Hamlib `rigctld` TCP CAT/PTT + `f8nt-audio` soundcard + `--vox` / CAT-PTT fallback
    ├── f8nt-radio-audio/       # Direct soundcard RX/TX manual/VOX driver (`--radio audio|vox`)
    └── f8nt-radio-sim/         # Built-in RF simulator (synthesizes live FT8 CQs & answers calls)
```

## Key Capabilities & Protocol Notes

- **TCI (`--radio tci`, default)**: WebSocket CAT + 64-byte little-endian `DataStream` binary audio (`RxAudioStream`, `TxChrono` lockstep `TxAudioStream` with fallback pacing), `tx_sensors_enable:true,200;` + `tx_sensors` (TCI 2.x) and legacy `tx_power`/`tx_swr`, `drive:<trx>,<pct>;`.
- **FlexRadio SmartSDR (`--radio flex`)**: UDP 4992 VITA-49 (`0xFFFF`) auto-discovery (`--flex-host auto`), SmartSDR TCP port 4992 (`slice tune`, `slice set mode=DIGU dax=<ch>`, `transmit set dax=1`, `transmit set rfpower=<0..100>`, `xmit 1/0`), VITA-49 DAX RX (`0x03E3` 24 kHz stereo f32 BE + `0x0123` mono i16 BE) & drift-free paced DAX TX (`128/24000 s` to UDP 4991), and dynamic `meter list` + VITA-49 `0x8002` `FWDPWR`/`SWR`/S-meter scaling. Full wire spec in `docs/FLEXRADIO-API.md`.
- **Hamlib + Soundcard (`--radio hamlib`)**: `rigctld` TCP (`f`/`F`, `m`/`M`, `t`/`T`, `l STRENGTH`, `l/L RFPOWER`, live `200 ms` TX polling of `RFPOWER_METER_WATTS`/`SWR`) paired with `f8nt-audio` `cpal` I/O. Supports `--vox` to key via VOX audio instead of CAT PTT, and falls back gracefully if `T 1` returns negative `RPRT`.
- **Direct Soundcard / VOX (`--radio audio` or `--radio vox`)**: No CAT required; user sets radio to VOX. Configurable `--vox-lead-ms` (default `100 ms`), local freq/mode tracking for ADIF & per-band queues, `-`/`+` & `:power` scale software TX drive.
- **Radio Power & Live TX Metering**: CLI `--power <0..100>`, `-`/`+` keys (5% steps), `:power <0..100>` command; top bar shows `DRV:<pct>%` and live highlighted `OUT:<W>` + color-coded `SWR:<val>:1` (`HIGH SWR!` alert at `>= 2.5`) during PTT, plus `TX meter:` event log entry on TX completion.
- **Persistent Config & First-Run Quick Start**: Saves to `~/.config/f8nt/config.json` (`--config` to override); explicit CLI flags always override saved config; auto-launches 4-step Quick Start TUI on first run (or anytime via `--setup`); `:save` persists immediately and clean shutdown auto-retains updated runtime settings when a config file exists.

## Build & Verification

```bash
cargo test --workspace   # 59 tests across all 9 crates, 0 warnings
cargo build --release    # produces target/release/f8nt
./target/release/f8nt --help
./target/release/f8nt --list-audio
```

## Known Follow-ups / Next Ideas

- Add a `VOX PTT` toggle field directly to the Hamlib step in `src/quickstart.rs` (currently configurable via `--vox` CLI flag or `config.json`).
- On-air hardware verification with real TCI (ExpertSDR3 / Thetis), FlexRadio SmartSDR, and VOX soundcard setups.
- Optional Big CTY `cty.dat` DXCC / entity labeling in Band Activity and Recent CQs (mirroring `ft8-call-queue`).
- Adding new radio protocols (e.g. Icom CI-V, Kenwood/Elecraft serial) simply requires a new `crates/f8nt-radio-<proto>` implementing `f8nt_radio::RadioDriver` + one arm in `src/radio.rs`.
