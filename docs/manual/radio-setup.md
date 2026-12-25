# Radio setup

Pick one backend with `--radio` (or choose it in the first-run wizard). All examples use `cargo run --release --`; with a built binary, run `./target/release/f8nt` instead.

| Backend | `--radio` | Use it for |
|---------|-----------|------------|
| TCI | `tci` (default) | ExpertSDR3, SunSDR2, Thetis |
| FlexRadio | `flex` | SmartSDR over the network, no virtual cables ([API notes](../FLEXRADIO-API.md)) |
| Hamlib | `hamlib` | Any rig `rigctld` supports, with a local soundcard |
| Direct soundcard | `audio` / `vox` | Any radio with VOX, no CAT |
| Simulator | `sim` | Trying F8nt with no hardware |

## Soundcard names

`--audio-in` / `--audio-out` match part of a device name. If a device you name is **not found**, that direction is disabled and the log says so; F8nt does not fall back to the system default. With no name given, the default device is used. 44.1 kHz and 48 kHz devices both work.

## TCI (Default — ExpertSDR3 / SunSDR2 / Thetis)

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

## Hamlib (`rigctld` + Local Soundcard)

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

### Hybrid `rigctld` CAT + soundcard with VOX keying

`rigctld` handles frequency, mode, S-meter and RF power while audio flows through the local soundcard. Add `--vox` to key TX via your radio's VOX (no `T 1`/`T 0` sent to `rigctld`), with an optional `--vox-lead-ms` lead-in tone (default `100`; `0` = none):

```bash
cargo run --release -- --radio hamlib --rigctld 127.0.0.1:4532 \
  --audio-in "USB Audio" --audio-out "USB Audio" --vox --vox-lead-ms 100
```

Without `--vox`, CAT PTT is used; if `rigctld` rejects PTT (rig with no CAT PTT), f8nt logs a warning and falls back to soundcard/VOX keying for that transmission instead of dropping the CAT connection.

## Direct soundcard (VOX / Manual, no CAT)

Connect your radio's audio in/out to a local soundcard and enable **VOX** on the radio. F8nt plays TX audio (preceded by a short VOX trigger lead-in) and the radio keys itself. Frequency/mode are tracked locally (band switching, per-band queues and ADIF logging still work); set the radio's dial yourself. `-`/`+` and `:power` scale the TX audio level (VOX/ALC drive).

```bash
cargo run --release -- --call W1AW --grid FN31 --radio audio \
  --audio-in "USB Audio" --audio-out "USB Audio" --vox-lead-ms 100 --band 20m
```

`--radio vox` is an alias for `--radio audio`.

If `rigctld` stops answering (more than 0.8 s for a reply), F8nt reconnects. A transmission in progress is abandoned and the radio unkeyed, and anything queued while disconnected is dropped, not sent late.

## Built-in RF simulator (No Radio Hardware Needed)

Try the full decoder, waterfall, QSO sequencer, and call queue offline:

```bash
cargo run --release -- \
  --call W1AW \
  --grid FN31 \
  --radio sim \
  --band 20m \
  --mode ft8
```

## FlexRadio

F8nt talks to SmartSDR directly: UDP 4992 discovery, the TCP/IP control channel, and VITA-49 DAX audio and meters. No DAX virtual cable or CAT driver is needed.

```bash
cargo run --release -- --call W1AW --grid FN31 --radio flex --flex-host auto --flex-slice 0 --flex-dax-ch 1
```

F8nt transmits only while its slice is the radio's transmit slice ([details](safety.md#when-f8nt-will-not-transmit)).

See the [FlexRadio API notes](../FLEXRADIO-API.md) for the protocol details, MultiFLEX binding (`--flex-client-id`) and headless GUI mode (`--flex-gui`).

[← Manual index](README.md)
