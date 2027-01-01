# CLI reference

Every flag below can also be saved in `~/.config/f8nt/config.json` (use `:save`, or re-run the [setup wizard](getting-started.md)). An explicit flag always overrides the saved value for that run.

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
| `--max-pa-temp <C>` | `0` | Safety: lock out TX if the PA is hotter than C °C (`0` = off; FlexRadio and TCI) |
| `--qrz-api-key <KEY>` (alias `--qrz-key`) | *(none)* | QRZ.com Logbook API key for automatic QSO upload on completion |
| `--no-event-log` | off | Don't write the persistent event log |
| `--view <auto\|slim\|full>` | `auto` | Layout: `auto` uses the slim phone view below 80 columns, `slim` forces it, `full` forces the two-column view |
| `--heard-me` | off | Start with [Heard Me](heard-me.md) on (subscribes to the PSK Reporter MQTT feed with your callsign) |
| `--no-answering-machine` | off | Start with the answering machine switched off (`W` toggles; `:save` persists) |
| `--hide-helpers` | off | Start with the per-pane helper footers hidden (`F` toggles; `:save` persists) |
| `--psk-reporter` | off | Report heard stations to PSK Reporter (UDP/IPFIX, batched every ~2 min; needs `--call` and `--grid`) |
| `--bands <CSV>` | *(all)* | Optional comma-separated bands to watch (e.g. `20m,40m`) |
| `--modes <CSV>` | *(all)* | Optional comma-separated modes to watch (e.g. `FT8,FT4`) |
| `--call-b4` | `false` | Allow calling stations already worked today on the same band |
| `--tx-turns <N>` (alias `--max-attempts`) | `3` | Max TX attempts per QSO step before halting/moving on (`0` = off) |
| `--silence-timeout <SEC>` | `90` | Silence watchdog seconds before rotating active station (`0` = off) |
| `--cq-ttl <SEC>` | `600` | Recent CQ TTL in seconds (`0` = never expire) |
| `--queue-mode <pounce\|hunt>` | `pounce` | Queue calling mode: reply on a fresh CQ, or keep calling queued stations heard in Recent CQs |
| `--queue-sort <name>` | `manual` | Queue sort and calling order: `manual`, `called-low`, `called-high`, `loud`, `soft`, `near`, `far`, `lever`, `recent`, `oldest`, `final`, `random`, `wanted`; two joined with `+` combine them (`final+far`) |
| `--run-directive <D>` | `POTA` | CQ directive sent in [Run mode](call-queue.md#run-mode-activating); `none` for plain CQ |
| `--run-freq <HZ>` | current offset | TX audio offset held in Run mode |
| `--cq-every-qsos <N>` | `5` | Run calls CQ again after this many QSOs without one (`0` = off) |
| `--cq-every-min <MIN>` | `10` | Run calls CQ again after this many minutes without one (`0` = off) |
| `--cmd-history <N>` | `10` | Commands kept for recall in the command bar |
| `--run-timeout <MIN>` | `10` | Run stops transmitting after this long without a key press (`0` = off) |
| `--am-max <N>` | `12` | Callers the answering machine keeps (`0` = unlimited) |
| `--am-order <NAME>` | `recent` | Answering order: `recent`, `first`, `loud`, `weak` or `far` |
| `--collapsed <LIST>` | none | Panes to start [collapsed](keybindings.md#collapsing-panes), comma-separated |
| `--cq-odd` | off | Start a CQ or Run on the odd slot instead of even (`:cq-slot`) |
| `--event-upload` | off | Upload special event contacts to QRZ |
| `--awards <list>` | `a250,was,dxcc,grid` | Priority for the [Wanted sort](call-queue.md#wanted-awards): `a250`, `was`, `dxcc`, `grid`, `wpx` |
| `--lever-unqueued` | off | With the Lever sort, also call CQs that match a lever but are not queued |
| `--power-step <1..50>` | `5` | Percent added or removed by `-`/`+` and `:power +`/`-` |
| `--swr-step <STEP>` | `0.1` | SWR limit change for `:swr +`/`-` (`2`/`.2` = 0.2, `02`/`.02` = 0.02) |
| `--units <metric\|imperial>` | `metric` | Show distances in kilometres or miles (key `U`; `:save` persists) |
| `--single-band` | off | Queue pane shows only the current band and mode, without `[band/mode]` tags (key `b`) |
| `--arm` | `false` | Start with the FT8 call queue armed |
| `--invert-band-activity` | `false` | Show oldest decodes at top of Band Activity (default is newest on top) |
| `--config <PATH>` | `~/.config/f8nt/config.json` | Persistent JSON config file path |
| `--setup` | `false` | Run the interactive Quick Start wizard and save preferences |
| `--no-setup` | `false` | Skip automatic first-run Quick Start wizard |

[← Manual index](README.md)
