# Logging and integrations

## ADIF log

Every completed QSO is appended to the ADIF file (`--adif`, default `~/.config/f8nt/f8nt.adi`). Existing records are also read at start to drive worked-before (`[B4]`) marks and the session counters in the bottom-right of the screen.

- The **COMMENT** field is `Sent: <report> Rcvd: <report> | F8NT`.
- FT8 is logged as `MODE=FT8`; FT4 as `MODE=MFSK` with `SUBMODE=FT4` (ADIF 3.1.4).
- When a QSO is logged, a green banner appears in the Active QSO pane and the screen flashes briefly.

## QRZ Logbook upload

Set your QRZ Logbook API key and every logged QSO is uploaded in the background (the TUI never waits on the network):

```text
:qrz-key YOUR-KEY      set the key (then :save to keep it)
:qrz-key               show status (key masked)
:qrz-key clear         turn uploads off
```

Or pass `--qrz-api-key`. The result appears in the event log and in the logged banner (`QRZ …`, `QRZ ✔`, `QRZ ✘fail`).

The key is stored in plain text in `~/.config/f8nt/config.json`, outside the repository. F8nt saves that file readable only by you, and `config.json` is git-ignored. Never commit it.

## PSK Reporter

Off by default. When enabled, F8nt reports every station it decodes (callsign, grid if known, SNR, frequency, mode) to [PSK Reporter](https://pskreporter.info), using your `--call` and `--grid` as the receiving station.

```text
:psk on        enable (then :save to keep it)
:psk off       disable
```

or `--psk-reporter`. Spots are batched about every 2 minutes, and the same call is not re-sent on the same band within 10 minutes. This shares your callsign and grid with a public service, which is why it is opt-in.

[← Manual index](README.md)
