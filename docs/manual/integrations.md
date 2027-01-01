# Logging and integrations

## ADIF log

You can view, rename and rotate logs from the [logbook screen](logbook.md). Every completed QSO is appended to the ADIF file (`--adif`, default `~/.config/f8nt/f8nt.adi`). Existing records are also read at start to drive worked-before (`[B4]`) marks and the log total in the bottom-right of the screen, beside the session count and how many of those are on the current band (for example `Session 12 | 20m 7`). The session and band counts belong to the callsign on the air: switching to an event callsign shows that callsign's contacts, and switching back restores your own.

- **When a QSO is logged:** (1) when the other station sends its closing message (`RR73`, `RRR`, or `73`) while you are in an exchange with it, or (2) the moment your own `RR73` goes out after you received their R-report, since reports have then been exchanged both ways. Many stations never send a 73, so (2) means they are still logged. If their R-report is decoded while you are still transmitting your report, your `RR73` goes out in your next slot and the QSO is logged only after it has been sent. (Earlier builds logged at once and never sent the `RR73`.) A late 73 does not log twice. If their R-report repeats after you've moved on, F8nt sends a courtesy 73. Closing messages from stations you aren't working are ignored (a worked station that keeps repeating RR73 still gets a courtesy 73). Selecting their `RR73`/`RRR`/`73` in Band Activity with `Enter` logs it too.
- **Late closing messages:** F8nt remembers the reports of an unfinished exchange for 30 minutes, per station and band. If it moves on and their `RR73` arrives later, the contact is logged with both reports. The sent report is the one that actually went out. (The memory is lost on restart.)
- **No report, no automatic log:** a closing message from a station that never sent you a report is not logged on its own; the event log says `closed without reports exchanged — not logged`. Selecting it with `Enter` still logs it.
- A report you never received is left blank (`RST_RCVD` empty), not invented.
- The **COMMENT** field is `Sent: <report> Rcvd: <report> | F8NT | PWR <watts>W <n>%`, for example `| PWR 25W 42%`: the measured output of the last transmission, then the radio's drive setting. Either is left out if the radio doesn't report it. The watts are also logged as `TX_PWR`. QRZ uploads carry the same comment.
- FT8 is logged as `MODE=FT8`; FT4 as `MODE=MFSK` with `SUBMODE=FT4` (ADIF 3.1.4).
- When a QSO is logged, a green banner appears in the Active QSO pane and the screen flashes briefly.

If a record can't be written to the ADIF file, the status bar says so and the event log file keeps the full record on an `UNSAVED ADIF:` line. The station is still marked as worked (and still uploaded to QRZ).

## QRZ Logbook upload

Set your QRZ Logbook API key and every logged QSO is uploaded in the background (the TUI never waits on the network). The exception is [special event](call-queue.md#special-events) contacts, which are not uploaded by default:

```text
:qrz-key YOUR-KEY      set the key (then :save to keep it)
:qrz-key               show status (key masked)
:qrz-key clear         turn uploads off
```

Or pass `--qrz-api-key`. The result appears in the event log and in the logged banner (`QRZ …`, `QRZ ✔`, `QRZ ✘fail`).

**Retries and pending uploads.** An upload QRZ has not yet accepted is kept in a file next to your ADIF log (`f8nt.adi.qrz-pending.json` by default), so it survives a restart. The file never contains your API key.

| What happens | What F8nt does |
|--------------|----------------|
| Network error, timeout, or server error | Retries after 30 s, doubling up to every 30 minutes |
| QRZ refuses the **API key** | Holds every pending upload until you set a different key with `:qrz-key`. After a restart the configured key is tried once |
| QRZ rejects the **record** | Does not retry. The contact is still in your ADIF log |
| QRZ already has the record | Counts it as uploaded |

Without a key, pending uploads are kept until one is set.

The key is stored in plain text in `~/.config/f8nt/config.json`, outside the repository. F8nt saves that file readable only by you, and `config.json` is git-ignored. Never commit it.

## PSK Reporter

Off by default. When enabled, F8nt reports every station it decodes (callsign, grid if known, SNR, frequency, mode) to [PSK Reporter](https://pskreporter.info), using your `--call` and `--grid` as the receiving station.

```text
:psk on        enable (then :save to keep it)
:psk off       disable
```

or `--psk-reporter`. It needs `--call` and `--grid` set. Spots are batched about every 2 minutes, and the same call is not re-sent on the same band within 10 minutes. This shares your callsign and grid with a public service, which is why it is opt-in.


## Heard Me (PSK Reporter MQTT)

Who is receiving *you* is shown by the opt-in **Heard Me** screen (`B`), fed by the public PSK Reporter MQTT feed. It sends your callsign to `mqtt.pskreporter.info`; see [Heard Me](heard-me.md) for the privacy details, keys and map.

[← Manual index](README.md)
